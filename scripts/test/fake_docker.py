#!/usr/bin/env python3
"""A fake Docker Engine API on a unix socket, for tests and screenshots of the Docker / Podman menus.

It keeps containers, images, volumes, networks and build cache in memory and answers the endpoints
src/containers/engine.rs uses: _ping, version, info, containers (list, inspect, start/stop/restart/pause/unpause/
kill, delete, prune), images (list, delete, prune), volumes (list, inspect, create, delete, prune), networks (list,
inspect, delete, prune), system/df, build/prune and a live /events stream. Nothing real is touched.

    python3 -I fake_docker.py SOCKET [--podman] [--delay SECONDS] [--empty] [--many N] [--no-build-cache]

  --podman          answer as Podman (version "Podman Engine", a "podman" default network, no build cache API)
  --delay S         each changing call waits S seconds first (to see the progress of a bulk run)
  --empty           start with nothing (only the built-in networks)
  --many N          N more stopped containers "batch-1".."batch-N" (long lists)
  --no-build-cache  /build/prune answers 404 and /system/df has no BuildCache (as some engines)

Items whose name contains "locked" refuse to be deleted (500 "device or resource busy"): a failed item for the
summary of a bulk run. Stop the server with SIGTERM (kill PID); it removes its socket.
"""
import json
import os
import signal
import socketserver
import sys
import threading
import time
import hashlib
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlsplit, parse_qs, unquote

ARGS = sys.argv[1:]
if not ARGS or ARGS[0].startswith("-"):
    print(__doc__)
    sys.exit(2)
SOCK = ARGS[0]
PODMAN = "--podman" in ARGS
EMPTY = "--empty" in ARGS
NO_CACHE = "--no-build-cache" in ARGS or PODMAN


def opt(name, default):
    if name in ARGS:
        i = ARGS.index(name)
        if i + 1 < len(ARGS):
            return ARGS[i + 1]
    return default


DELAY = float(opt("--delay", "0"))
MANY = int(opt("--many", "0"))
MB = 1024 * 1024
NOW = int(time.time())
LOCK = threading.RLock()
EVENTS = threading.Condition(LOCK)
SEQ = [0]
LOG = []  # (seq, event json)


def hid(seed):
    return hashlib.sha256(seed.encode()).hexdigest()


def emit(kind, action, actor):
    """An event for the /events stream (the app reloads its lists on each)."""
    with EVENTS:
        SEQ[0] += 1
        LOG.append((SEQ[0], {"Type": kind, "Action": action, "status": action, "Actor": {"ID": actor, "Attributes": {}}, "time": int(time.time())}))
        del LOG[:-200]
        EVENTS.notify_all()


# ---------- the state ----------

IMAGES = {}  # id -> {tags, size, shared, created}
CONTAINERS = {}  # id -> {...}
VOLUMES = {}  # name -> {...}
NETWORKS = {}  # id -> {name, driver, scope, builtin, created}
CACHE = []  # build cache records


def add_image(tags, size_mb, age_days=3, shared_mb=0):
    i = "sha256:" + hid("img:" + (tags[0] if tags else str(len(IMAGES))))
    IMAGES[i] = {"tags": list(tags), "size": int(size_mb * MB), "shared": int(shared_mb * MB), "created": NOW - age_days * 86400}
    return i


def add_network(name, driver="bridge", scope="local", builtin=False):
    n = hid("net:" + name)
    NETWORKS[n] = {"name": name, "driver": driver, "scope": scope, "builtin": builtin, "created": NOW - 40 * 86400, "internal": False}
    return n


def add_volume(name, size_mb, anonymous=False, project=""):
    labels = {"com.docker.compose.project": project} if project else {}
    VOLUMES[name] = {"name": name, "size": int(size_mb * MB), "created": NOW - 9 * 86400, "labels": labels, "anonymous": anonymous}


def add_container(name, image, state="running", ports=(), volumes=(), networks=("bridge",), project="", size_mb=1, code=0):
    c = hid("ctr:" + name)
    img = next((k for k, v in IMAGES.items() if image in v["tags"]), None) or image
    CONTAINERS[c] = {
        "name": name, "image": image, "image_id": img, "state": state, "ports": list(ports), "volumes": list(volumes),
        "networks": list(networks), "project": project, "size": int(size_mb * MB), "created": NOW - 2 * 86400, "code": code,
    }
    return c


def find_net(ref):
    for k, n in NETWORKS.items():
        if k == ref or n["name"] == ref or k.startswith(ref):
            return k
    return None


def seed():
    # built-in networks: never deletable
    if PODMAN:
        add_network("podman", builtin=True)
    else:
        add_network("bridge", builtin=True)
        add_network("host", driver="host", builtin=True)
        add_network("none", driver="null", builtin=True)
    if EMPTY:
        return
    add_image(["nginx:alpine"], 48)
    add_image(["postgres:16", "postgres:latest"], 412, shared_mb=80)
    add_image(["redis:7"], 117)
    add_image(["node:22-slim"], 236, age_days=20)
    add_image(["busybox:latest"], 4.3, age_days=60)
    add_image(["myapp/api:1.4.2"], 188, age_days=1)
    add_image([], 92, age_days=12)  # dangling
    add_image([], 31, age_days=30)  # dangling
    add_image(["locked/base:1"], 66, age_days=90)
    add_network("shop_default")
    add_network("monitoring")
    add_network("old-net")
    add_network("legacy-overlay", driver="overlay", scope="swarm")
    add_network("locked-net")
    add_volume("shop_pgdata", 640, project="shop")
    add_volume("shop_redis", 12, project="shop")
    add_volume("grafana-data", 85)
    add_volume("old-backups", 1210)
    add_volume(hid("anon1"), 3, anonymous=True)
    add_volume("locked-cache", 40)
    add_container("shop-db-1", "postgres:16", ports=[(5432, 5432)], volumes=["shop_pgdata"], networks=["shop_default"], project="shop", size_mb=3)
    add_container("shop-redis-1", "redis:7", volumes=["shop_redis"], networks=["shop_default"], project="shop")
    add_container("shop-api-1", "myapp/api:1.4.2", ports=[(8080, 3000)], networks=["shop_default"], project="shop", size_mb=14)
    add_container("web", "nginx:alpine", ports=[(8081, 80)], networks=["bridge", "monitoring"])
    add_container("grafana", "nginx:alpine", state="exited", volumes=["grafana-data"], networks=["monitoring"], size_mb=22)
    add_container("migrate-once", "node:22-slim", state="exited", code=1, size_mb=8)
    add_container("scratchpad", "busybox:latest", state="created")
    add_container("paused-job", "redis:7", state="paused")
    add_container("locked-worker", "locked/base:1", state="exited", size_mb=5)
    for i in range(1, MANY + 1):
        add_container(f"batch-{i}", "busybox:latest", state="exited", size_mb=0.2)
    CACHE.extend([
        {"ID": hid("bc1")[:25], "Type": "regular", "Size": 380 * MB, "InUse": False, "Shared": False},
        {"ID": hid("bc2")[:25], "Type": "regular", "Size": 95 * MB, "InUse": False, "Shared": True},
        {"ID": hid("bc3")[:25], "Type": "source.local", "Size": 12 * MB, "InUse": True, "Shared": False},
    ])


seed()


# ---------- JSON shapes ----------

def users_of_image(iid):
    return [c for c in CONTAINERS.values() if c["image_id"] == iid]


def users_of_volume(name):
    return [c for c in CONTAINERS.values() if name in c["volumes"]]


def users_of_net(name):
    return [(k, c) for k, c in CONTAINERS.items() if name in c["networks"]]


def status_text(c):
    return {"running": "Up 2 hours", "paused": "Up 2 hours (Paused)", "created": "Created"}.get(c["state"], f"Exited ({c['code']}) 3 hours ago")


def container_json(cid, c):
    return {
        "Id": cid, "Names": ["/" + c["name"]], "Image": c["image"], "ImageID": c["image_id"], "Command": "sh",
        "Created": c["created"], "State": c["state"], "Status": status_text(c),
        "Ports": [{"IP": "0.0.0.0", "PrivatePort": pr, "PublicPort": pu, "Type": "tcp"} for pu, pr in c["ports"]],
        "Labels": ({"com.docker.compose.project": c["project"]} if c["project"] else {}),
        "Mounts": [{"Type": "volume", "Name": v, "Source": f"/var/lib/docker/volumes/{v}/_data", "Destination": "/data", "RW": True} for v in c["volumes"]],
        "NetworkSettings": {"Networks": {n: {"NetworkID": find_net(n) or "", "IPAddress": "172.18.0.2"} for n in c["networks"]}},
        "SizeRw": c["size"],
    }


def image_json(iid, i):
    return {
        "Id": iid, "RepoTags": i["tags"] or ["<none>:<none>"], "RepoDigests": [], "Size": i["size"], "SharedSize": i["shared"],
        "Created": i["created"], "Containers": len(users_of_image(iid)), "Labels": {},
    }


def volume_json(v):
    return {
        "Name": v["name"], "Driver": "local", "Mountpoint": f"/var/lib/docker/volumes/{v['name']}/_data", "Scope": "local",
        "CreatedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(v["created"])), "Labels": v["labels"], "Options": {},
        "UsageData": {"Size": v["size"], "RefCount": len(users_of_volume(v["name"]))},
    }


def network_json(nid, n):
    attached = {k: {"Name": c["name"], "EndpointID": hid(k + n["name"])[:16]} for k, c in users_of_net(n["name"])}
    return {
        "Name": n["name"], "Id": nid, "Created": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(n["created"])), "Scope": n["scope"],
        "Driver": n["driver"], "Internal": n["internal"], "Attachable": False, "IPAM": {"Driver": "default", "Config": []},
        "Containers": attached, "Options": {}, "Labels": {},
    }


def df_json():
    out = {
        "LayersSize": sum(i["size"] - i["shared"] for i in IMAGES.values()) + sum(i["shared"] for i in IMAGES.values()),
        "Images": [image_json(k, i) for k, i in IMAGES.items()],
        "Containers": [container_json(k, c) for k, c in CONTAINERS.items()],
        "Volumes": [volume_json(v) for v in VOLUMES.values()],
    }
    if not NO_CACHE:
        out["BuildCache"] = list(CACHE)
    return out


# ---------- the HTTP side ----------

class Fail(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status
        self.message = message


def changing():
    if DELAY > 0:
        time.sleep(DELAY)


def flag(q, name):
    return q.get(name, ["0"])[0] in ("1", "true", "True")


def filters(q):
    try:
        return json.loads(q.get("filters", ["{}"])[0] or "{}")
    except ValueError:
        return {}


def container_ref(ref):
    with LOCK:
        for k, c in CONTAINERS.items():
            if k == ref or k.startswith(ref) or c["name"] == ref:
                return k
    raise Fail(404, f"No such container: {ref}")


def image_ref(ref):
    with LOCK:
        for k, i in IMAGES.items():
            if k == ref or k.replace("sha256:", "").startswith(ref.replace("sha256:", "")) or ref in i["tags"]:
                return k
    raise Fail(404, f"No such image: {ref}")


def delete_container(cid, force, volumes):
    c = CONTAINERS[cid]
    if "locked" in c["name"]:
        raise Fail(500, f"unable to remove container {c['name']}: device or resource busy")
    if c["state"] in ("running", "paused") and not force:
        raise Fail(409, f"cannot remove container \"/{c['name']}\": container is running: stop the container before removing or force remove")
    del CONTAINERS[cid]
    if volumes:
        for v in c["volumes"]:
            if VOLUMES.get(v, {}).get("anonymous") and not users_of_volume(v):
                del VOLUMES[v]
    emit("container", "destroy", cid)
    return c["size"]


def delete_image(iid, ref, force):
    i = IMAGES[iid]
    if any("locked" in t for t in i["tags"]):
        raise Fail(500, "image is locked by a running build: device or resource busy")
    users = users_of_image(iid)
    running = [c for c in users if c["state"] in ("running", "paused")]
    if running:
        raise Fail(409, f"conflict: unable to delete {iid[7:19]} (cannot be forced) - image is being used by running container {running[0]['name']}")
    if users and not force:
        raise Fail(409, f"conflict: unable to delete {iid[7:19]} (must be forced) - image is being used by stopped container {users[0]['name']}")
    if ref in i["tags"] and len(i["tags"]) > 1:
        i["tags"].remove(ref)
        emit("image", "untag", iid)
        return [{"Untagged": ref}]
    if len(i["tags"]) > 1 and not force:
        raise Fail(409, f"conflict: unable to delete {iid[7:19]} (must be forced) - image is referenced in multiple repositories")
    out = [{"Untagged": t} for t in i["tags"]] + [{"Deleted": iid}]
    del IMAGES[iid]
    for c in users:
        c["image_id"] = iid  # a stopped container keeps the id of a force-deleted image
    emit("image", "delete", iid)
    return out


def delete_volume(name, force):
    v = VOLUMES[name]
    if "locked" in name:
        raise Fail(500, f"remove {name}: device or resource busy")
    users = users_of_volume(name)
    if users:
        raise Fail(409, f"remove {name}: volume is in use - [{users[0]['name']}]")
    del VOLUMES[name]
    emit("volume", "destroy", name)
    return v["size"]


def delete_network(nid):
    n = NETWORKS[nid]
    if n["builtin"]:
        raise Fail(403, f"{n['name']} is a pre-defined network and cannot be removed")
    if "locked" in n["name"]:
        raise Fail(500, f"error while removing network: {n['name']}: device or resource busy")
    if users_of_net(n["name"]):
        raise Fail(403, f"error while removing network: network {n['name']} id {nid[:12]} has active endpoints")
    del NETWORKS[nid]
    emit("network", "destroy", nid)


def route(method, path, q, body):
    """(status, json or None) of one call; raises Fail."""
    parts = [unquote(p) for p in path.strip("/").split("/")]
    # a versioned path (/v1.43/containers/json) is the same call
    if parts and parts[0].startswith("v1."):
        parts = parts[1:]
    p0 = parts[0] if parts else ""
    with LOCK:
        if path.endswith("/_ping"):
            return 200, "OK"
        if p0 == "version":
            if PODMAN:
                return 200, {"Version": "5.2.3", "ApiVersion": "1.41", "Os": "linux", "Arch": "amd64", "Components": [{"Name": "Podman Engine", "Version": "5.2.3"}]}
            return 200, {"Version": "27.3.1", "ApiVersion": "1.47", "Os": "linux", "Arch": "amd64", "KernelVersion": "6.10"}
        if p0 == "info":
            return 200, {"OperatingSystem": "Fake Linux (nxtest)", "Name": "nxtest-fake", "Containers": len(CONTAINERS), "Images": len(IMAGES)}
        if p0 == "system" and parts[1:] == ["df"]:
            return 200, df_json()
        if p0 == "build" and parts[1:] == ["prune"] and method == "POST":
            if NO_CACHE:
                raise Fail(404, "page not found")
            changing()
            gone = [b for b in CACHE if not b["InUse"] and (flag(q, "all") or not b["Shared"])]
            for b in gone:
                CACHE.remove(b)
            return 200, {"CachesDeleted": [b["ID"] for b in gone], "SpaceReclaimed": sum(b["Size"] for b in gone)}

        # ----- containers -----
        if p0 == "containers":
            if parts[1:] == ["json"]:
                show_all = flag(q, "all")
                want = filters(q).get("label", [])
                want = want if isinstance(want, list) else list(want)

                def labelled(j):
                    labels = j["Labels"]
                    for w in want:
                        k, _, v = w.partition("=")
                        if k not in labels or (v and labels[k] != v):
                            return False
                    return True
                out = [container_json(k, c) for k, c in CONTAINERS.items() if show_all or c["state"] == "running"]
                return 200, [j for j in out if labelled(j)]
            if parts[1:] == ["prune"] and method == "POST":
                changing()
                gone, space = [], 0
                for k in [k for k, c in CONTAINERS.items() if c["state"] in ("exited", "created", "dead")]:
                    try:
                        space += delete_container(k, False, False)
                        gone.append(k)
                    except Fail:
                        pass
                return 200, {"ContainersDeleted": gone, "SpaceReclaimed": space}
            if len(parts) >= 2:
                cid = container_ref(parts[1])
                c = CONTAINERS[cid]
                if len(parts) == 2 and method == "DELETE":
                    changing()
                    delete_container(cid, flag(q, "force"), flag(q, "v"))
                    return 204, None
                if len(parts) == 3 and parts[2] == "json":
                    j = container_json(cid, c)
                    j.update({"Name": "/" + c["name"], "State": {"Status": c["state"], "Running": c["state"] == "running", "ExitCode": c["code"]}, "Config": {"Image": c["image"], "Env": [], "Cmd": ["sh"]}, "HostConfig": {}})
                    return 200, j
                if len(parts) == 3 and method == "POST":
                    act = parts[2]
                    changing()
                    if act == "start":
                        if c["state"] == "running":
                            return 304, None
                        c["state"] = "running"
                    elif act in ("stop", "kill"):
                        if c["state"] not in ("running", "paused"):
                            return 304, None
                        c["state"], c["code"] = "exited", (0 if act == "stop" else 137)
                    elif act == "restart":
                        c["state"] = "running"
                    elif act == "pause":
                        if c["state"] != "running":
                            raise Fail(409, f"Container {cid[:12]} is not running")
                        c["state"] = "paused"
                    elif act == "unpause":
                        if c["state"] != "paused":
                            raise Fail(409, f"Container {cid[:12]} is not paused")
                        c["state"] = "running"
                    else:
                        raise Fail(404, "page not found")
                    emit("container", act, cid)
                    return 204, None

        # ----- images -----
        if p0 == "images":
            if parts[1:] == ["json"]:
                return 200, [image_json(k, i) for k, i in IMAGES.items()]
            if parts[1:] == ["prune"] and method == "POST":
                changing()
                dangling = filters(q).get("dangling", ["true"])
                only_dangling = (dangling if isinstance(dangling, list) else list(dangling))[0] in ("true", "1", True)
                deleted, space = [], 0
                for k in list(IMAGES):
                    i = IMAGES[k]
                    if users_of_image(k) or (only_dangling and i["tags"]):
                        continue
                    try:
                        size = i["size"] - i["shared"]
                        deleted += delete_image(k, k, True)
                        space += size
                    except Fail:
                        pass
                return 200, {"ImagesDeleted": deleted or None, "SpaceReclaimed": space}
            if len(parts) >= 2 and method == "DELETE":
                ref = "/".join(parts[1:])
                iid = image_ref(ref)
                changing()
                return 200, delete_image(iid, ref, flag(q, "force"))
            if len(parts) >= 3 and parts[-1] == "json":
                iid = image_ref("/".join(parts[1:-1]))
                return 200, image_json(iid, IMAGES[iid])

        # ----- volumes -----
        if p0 == "volumes":
            if len(parts) == 1 and method == "GET":
                return 200, {"Volumes": [volume_json(v) for v in VOLUMES.values()], "Warnings": []}
            if parts[1:] == ["prune"] and method == "POST":
                changing()
                every = filters(q).get("all", ["false"])
                every = (every if isinstance(every, list) else list(every))[0] in ("true", "1", True)
                gone, space = [], 0
                for name in list(VOLUMES):
                    v = VOLUMES[name]
                    if users_of_volume(name) or (not every and not v["anonymous"]):
                        continue
                    try:
                        space += delete_volume(name, False)
                        gone.append(name)
                    except Fail:
                        pass
                return 200, {"VolumesDeleted": gone, "SpaceReclaimed": space}
            if parts[1:] == ["create"] and method == "POST":
                b = json.loads(body or b"{}")
                name = b.get("Name") or hid(str(time.time()))
                add_volume(name, 0)
                VOLUMES[name]["labels"] = b.get("Labels") or {}
                emit("volume", "create", name)
                return 201, volume_json(VOLUMES[name])
            if len(parts) == 2:
                name = parts[1]
                if name not in VOLUMES:
                    raise Fail(404, f"get {name}: no such volume")
                if method == "DELETE":
                    changing()
                    delete_volume(name, flag(q, "force"))
                    return 204, None
                return 200, volume_json(VOLUMES[name])

        # ----- networks -----
        if p0 == "networks":
            if len(parts) == 1 and method == "GET":
                # as the engines answer the list: without the attached containers
                return 200, [dict(network_json(k, n), Containers={}) for k, n in NETWORKS.items()]
            if parts[1:] == ["prune"] and method == "POST":
                changing()
                gone = []
                for k in list(NETWORKS):
                    n = NETWORKS[k]
                    if n["builtin"] or users_of_net(n["name"]):
                        continue
                    try:
                        delete_network(k)
                        gone.append(n["name"])
                    except Fail:
                        pass
                return 200, {"NetworksDeleted": gone}
            if len(parts) == 2:
                nid = find_net(parts[1])
                if not nid:
                    raise Fail(404, f"network {parts[1]} not found")
                if method == "DELETE":
                    changing()
                    delete_network(nid)
                    return 204, None
                return 200, network_json(nid, NETWORKS[nid])
    raise Fail(404, "page not found")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        if os.environ.get("FAKE_DOCKER_LOG"):
            sys.stderr.write("fake-docker: " + (fmt % args) + "\n")

    def address_string(self):
        return "unix"

    def send(self, status, data):
        raw = b"" if data is None else (data.encode() if isinstance(data, str) else json.dumps(data).encode())
        self.send_response(status)
        if data is not None:
            self.send_header("Content-Type", "text/plain" if isinstance(data, str) else "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(raw)
        self.close_connection = True

    def handle_any(self, method):
        u = urlsplit(self.path)
        q = parse_qs(u.query)
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n) if n else b""
        if u.path.rstrip("/").endswith("/events"):
            return self.events()
        try:
            status, data = route(method, u.path, q, body)
        except Fail as e:
            status, data = e.status, {"message": e.message}
        except Exception as e:  # a bug of the fake: say so
            status, data = 500, {"message": f"fake server error: {e!r}"}
        self.send(status, data)

    def events(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        with EVENTS:
            seen = SEQ[0]
        try:
            while True:
                with EVENTS:
                    EVENTS.wait_for(lambda: SEQ[0] > seen, timeout=15)
                    new = [e for s, e in LOG if s > seen]
                    seen = SEQ[0]
                chunk = "".join(json.dumps(e) + "\n" for e in new).encode()
                if not chunk:
                    continue
                self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        self.close_connection = True

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")

    def do_DELETE(self):
        self.handle_any("DELETE")

    def do_PUT(self):
        self.handle_any("PUT")

    def do_HEAD(self):
        self.handle_any("HEAD")


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


def main():
    if os.path.exists(SOCK):
        os.unlink(SOCK)
    os.makedirs(os.path.dirname(SOCK) or ".", exist_ok=True)
    srv = Server(SOCK, Handler)
    os.chmod(SOCK, 0o600)

    def stop(*_):
        try:
            os.unlink(SOCK)
        finally:
            os._exit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    print(f"fake {'podman' if PODMAN else 'docker'} on unix://{SOCK} (pid {os.getpid()})", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
