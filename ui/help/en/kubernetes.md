# Kubernetes

Browse a cluster, read logs, open shells in pods, edit and apply YAML, forward ports, watch CPU and memory, and manage Helm releases — with kubectl and helm.

[Open Kubernetes](action:nav.k8s)

## What you need

The menu runs the **kubectl** and **helm** programs of this machine. It talks to the cluster exactly as they do in a
terminal, with your kubeconfig and its credentials.

- [Check kubectl](action:help.open:dep:kubectl) shows how to install it on your distribution.
- [Check Helm](action:help.open:dep:helm) — only the **Helm** tab needs it.

When one of them is missing, the menu says so at the top with the command to install it. After installing, click
**Check again** (or ↻).

## Kubeconfig, context and namespace

The bar at the top picks **where** everything happens:

| Picker | What it does |
|---|---|
| **Kubeconfig** | *Default* is `$KUBECONFIG`, else `~/.kube/config`. **+** adds another kubeconfig file (Neximus remembers its path on this machine; the file is not copied). The trash button forgets it again. |
| **Context** | The cluster and user to use. Your kubeconfig is **never changed**: the context is passed to each command (`--context`), so other terminals keep theirs. |
| **Namespace** | One namespace, or **All namespaces**. A context's own namespace is picked when you switch to it. |
| **Auto-refresh** | Reloads the list every 5 s (and the Metrics tab every 10 s) while the menu is shown. |

## Cluster

The left column lists the kinds: Pods, Deployments, StatefulSets, DaemonSets, ReplicaSets, Jobs, CronJobs, Services,
Ingresses, ConfigMaps, Secrets, PVCs, PVs, Nodes, Namespaces, Events and CRDs. The table shows what `kubectl get`
shows (ready, status, restarts, age...), with colours: green is fine, orange needs a look, red is failing. Click a
column header to sort; the filter box keeps the rows that contain every word you type.

Select a row: its **description** shows below, with the actions of its kind.

| Kind | Actions |
|---|---|
| every kind | **Describe**, **Events** (of this object), **YAML** (opens the YAML tab), **Delete** (asks first) |
| Pods | **Logs**, **Shell**, **Port-forward…** |
| Deployments, StatefulSets | **Scale…**, **Restart** (rollout restart), **Rollout status**, **History**, **Undo…** |
| DaemonSets | **Restart**, **Rollout status**, **History**, **Undo…** |
| Services | **Port-forward…** |
| Secrets | **Data** (keys, values hidden) and **Reveal values** (decoded from base64) |
| ConfigMaps | **Data** |
| CRDs | **Browse objects**: the objects of that custom kind join the left column |
| Namespaces | **Use this namespace** |

Double-click opens the logs of a pod, the objects of a CRD, or switches to a namespace.

## YAML

**YAML** on an object loads it here (`kubectl get -o yaml`, without the managed fields). Edit it, then:

- **Diff** — what applying would change (`kubectl diff`): `-` lines are in the cluster now, `+` lines after apply.
- **Dry run** — the API server checks everything (validation, admission) and saves nothing.
- **Apply** — `kubectl apply` (it asks first).

**New** starts an empty manifest, **Open file…** / **Save as…** read and write files. Several documents separated by
`---` are fine.

**From disk** applies a file, a folder of manifests (**Subfolders** adds `-R`) or a **kustomization** folder (`-k`,
ticked by itself when the folder has a `kustomization.yaml`), with the same Diff / Dry run / Apply.

## Logs

**Logs** on a pod opens this tab. Pick the **container**, then **Follow** (new lines as they come), **Previous** (the
container before its last restart: what a crash printed), **Timestamps**, and how many lines from the end. The
**search** box shows only the lines that contain it. **Copy** copies the lines shown. The last 20 000 lines are kept.

## Terminal

**Shell** on a running pod opens `kubectl exec -it` in a terminal tab: bash when the image has it, else sh (or the
command you type). With several containers you pick one first. Closing a tab ends its shell.

## Port-forwards

**Port-forward…** on a pod or a service asks for the port in the cluster and a local port (80 becomes 8080 locally:
ports below 1024 need root). The tab lists running forwards: **Open** opens `http://localhost:PORT` in your browser,
**Stop** ends one. You can also start one from the form at the top of the tab. Forwards listen on 127.0.0.1 only and
**stop when Neximus quits**. When the pod goes away, the forward says it ended.

## Metrics

CPU and memory from `kubectl top`: every node with bars (orange above 75 %, red above 90 %), and the 15 busiest pods of
the namespace. The same numbers show in the **CPU** and **Memory** columns of the Pods and Nodes tables.

`kubectl top` needs **metrics-server** in the cluster. Without it the menu says so and shows how to install it:

```bash
kubectl apply -f https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml
```

(On a local kind or minikube cluster metrics-server may also need `--kubelet-insecure-tls`.)

## Helm

The releases of the cluster (`helm list`, every namespace or only the one picked), failed and pending ones included.
Select one for:

- **Status**, **Values** (what was given at install / upgrade), **All values** (chart defaults included), **History**.
- **Upgrade…** — chart (`repo/chart`, a folder, a `.tgz` or `oci://`), version, a values file and inline values (the
  current ones are filled in), **Reuse values**.
- **Rollback…** — pick a revision of the history.
- **Uninstall** — asks first.

**+ Install chart** installs a new release (**Search…** looks the chart up in your repositories; **Create the
namespace** when it does not exist). **Repositories…** lists, adds, removes and updates the chart repositories
(`helm repo`).

## Good to know

- Everything runs as you: what the menu can do is what your kubeconfig user may do (RBAC). "Not allowed (RBAC)" means
  the cluster refused it.
- A cluster that does not answer shows *The cluster does not answer* with kubectl's message: check that it runs and
  that the context points at it.
- Edited YAML and inline values are written to a private temporary folder (only you can read it) and removed when
  Neximus quits.
