#!/bin/bash
# A fake kubectl / helm for the tests of the Kubernetes menu: prints the fixtures of this folder and records its
# arguments. Called by a wrapper: fake-kube.sh kubectl|helm ARGS... with FAKE_K8S_DIR (this folder) and FAKE_K8S_LOG.
D=${FAKE_K8S_DIR:-$(dirname "$0")}
tool=$1; shift
[ -n "${FAKE_K8S_LOG:-}" ] && printf '%s %s\n' "$tool" "$*" >> "$FAKE_K8S_LOG"
args=()
for a in "$@"; do
  case $a in --kubeconfig=*|--context=*|--kube-context=*|--request-timeout=*) ;; *) args+=("$a") ;; esac
done
set -- "${args[@]}"
has() { for x in "${args[@]}"; do [ "$x" = "$1" ] && return 0; done; return 1; }
if [ "$tool" = helm ]; then
  case "$1 $2" in
    "list "*) cat "$D/helm-list.json" ;;
    "history "*) cat "$D/helm-history.json" ;;
    "status "*) printf 'NAME: %s\nNAMESPACE: shop\nSTATUS: deployed\nREVISION: 4\nNOTES:\nThe shop is running.\n' "$2" ;;
    "get values") printf 'USER-SUPPLIED VALUES:\nreplicaCount: 2\nimage:\n  tag: "1.4"\n' ;;
    "repo list") cat "$D/helm-repos.json" ;;
    "repo add") echo "\"$3\" has been added to your repositories" ;;
    "repo update") echo "Update Complete. ⎈Happy Helming!⎈" ;;
    "repo remove") echo "\"$3\" has been removed from your repositories" ;;
    "search repo") cat "$D/helm-search.json" ;;
    "upgrade "*|"install "*) echo "Release \"$2\" has been upgraded. Happy Helming!"; echo "STATUS: deployed" ;;
    "rollback "*) echo "Rollback was a success! Happy Helming!" ;;
    "uninstall "*) echo "release \"$2\" uninstalled" ;;
    *) echo "Error: unknown command \"$1\" for \"helm\"" >&2; exit 1 ;;
  esac
  exit 0
fi
case $1 in
  config) cat "$D/config.json" ;;
  get)
    res=$2
    if [ "$res" = namespaces ]; then cat "$D/namespaces.json"; exit 0; fi
    if has yaml; then sed "s/^  name: .*/  name: $3/" "$D/pod.yaml"; exit 0; fi
    case " ${args[*]} " in *--field-selector=*) cat "$D/events.json"; exit 0 ;; esac
    if [ "$res" = pods ] && has --namespace=kube-system; then cat "$D/pods-kube-system.json"; exit 0; fi
    if [ -f "$D/$res.json" ]; then cat "$D/$res.json"; exit 0; fi
    echo "error: the server doesn't have a resource type \"$res\"" >&2; exit 1 ;;
  describe) sed "s/^Name: .*/Name:             $3/" "$D/describe.txt" ;;
  top)
    if [ -n "${FAKE_K8S_NOMETRICS:-}" ]; then echo "error: Metrics API not available" >&2; exit 1; fi
    if [ "$2" = nodes ]; then cat "$D/top-nodes.txt"; elif has --all-namespaces; then cat "$D/top-pods-all.txt"; else cat "$D/top-pods.txt"; fi ;;
  logs)
    cat "$D/logs.txt"
    if has --follow; then i=0; while true; do sleep 1; i=$((i+1)); echo "2026-11-15T10:00:$(printf %02d $((i%60)))Z INFO follow line $i"; done; fi ;;
  exec) echo "[fake kubectl exec: ${args[*]}]"; exec sh ;;
  port-forward)
    for a in "${args[@]}"; do case $a in *:*) pair=$a ;; esac; done
    echo "Forwarding from 127.0.0.1:${pair%%:*} -> ${pair##*:}"; echo "Forwarding from [::1]:${pair%%:*} -> ${pair##*:}"; exec sleep 100000 ;;
  diff) printf -- '--- /tmp/LIVE/apps.v1.Deployment.shop.web\n+++ /tmp/MERGED/apps.v1.Deployment.shop.web\n@@ -6,7 +6,7 @@\n spec:\n-  replicas: 2\n+  replicas: 3\n'; exit 1 ;;
  apply) if has --dry-run=server; then echo "deployment.apps/web configured (server dry run)"; else echo "deployment.apps/web configured"; fi ;;
  delete) echo "$2 \"$3\" deleted" ;;
  scale) echo "${2} scaled" ;;
  rollout)
    case $2 in
      status) echo "deployment \"${3#*/}\" successfully rolled out" ;;
      history) printf '%s\nREVISION  CHANGE-CAUSE\n1         <none>\n2         <none>\n3         <none>\n' "$3" ;;
      restart) echo "$3 restarted" ;;
      undo) echo "$3 rolled back" ;;
    esac ;;
  *) echo "error: unknown command \"$1\" for \"kubectl\"" >&2; exit 1 ;;
esac
