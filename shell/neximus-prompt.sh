# Neximus Agent Coder prompt for bash: colourful powerline segments, nothing to install.
# Used as bash's rcfile for agent shells when Settings > Terminal > Prompt is "Neximus".
# Segments: agent name > folder > git branch > exit code, then a chevron on the next line.

# the user's own setup first (aliases, PATH, nvm, ...); only the prompt is replaced
[ -f ~/.bashrc ] && . ~/.bashrc

# "#rrggbb" -> "r;g;b"
__nx_rgb() {
  local h=${1#\#}
  printf '%d;%d;%d' "0x${h:0:2}" "0x${h:2:2}" "0x${h:4:2}"
}

# dark text on light backgrounds, light text on dark ones
__nx_text() {
  local h=${1#\#}
  local luma=$(( (299 * 0x${h:0:2} + 587 * 0x${h:2:2} + 114 * 0x${h:4:2}) / 1000 ))
  if [ "$luma" -gt 150 ]; then printf '22;24;31'; else printf '248;250;252'; fi
}

# reads .git/HEAD walking up from the current folder; no git call, so the prompt stays fast
__nx_branch() {
  local dir=$PWD head
  while [ -n "$dir" ]; do
    if [ -f "$dir/.git/HEAD" ]; then
      read -r head < "$dir/.git/HEAD"
      case $head in
        'ref: refs/heads/'*) printf '%s' "${head#ref: refs/heads/}" ;;
        *) printf '%s' "${head:0:7}" ;;
      esac
      return
    fi
    dir=${dir%/*}
  done
}

__nx_prompt() {
  local code=$?
  local arrow=$''
  local color=${NEXIMUS_AGENT_COLOR:-#94a3b8}
  case $color in '#'[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]) ;; *) color='#94a3b8' ;; esac
  local c t
  c=$(__nx_rgb "$color")
  t=$(__nx_text "$color")
  __nx_git=$(__nx_branch)
  # the name and the branch are read from variables when the prompt is drawn, so nothing in them is ever run
  local ps="\[\e[48;2;${c}m\e[38;2;${t}m\] \${NEXIMUS_AGENT_NAME:-shell} "
  ps+="\[\e[48;2;59;130;246m\e[38;2;${c}m\]${arrow}\[\e[38;2;248;250;252m\] \w "
  local last='59;130;246'
  if [ -n "$__nx_git" ]; then
    ps+="\[\e[48;2;250;204;21m\e[38;2;${last}m\]${arrow}\[\e[38;2;22;24;31m\] \${__nx_git} "
    last='250;204;21'
  fi
  if [ "$code" -ne 0 ]; then
    ps+="\[\e[48;2;248;113;113m\e[38;2;${last}m\]${arrow}\[\e[38;2;22;24;31m\] ${code} "
    last='248;113;113'
  fi
  ps+="\[\e[0m\e[38;2;${last}m\]${arrow}\[\e[0m\]\n"
  if [ "$code" -ne 0 ]; then ps+="\[\e[38;2;248;113;113m\]"; else ps+="\[\e[38;2;74;222;128m\]"; fi
  if [ "$EUID" -eq 0 ]; then ps+="#"; else ps+=$'❯'; fi
  PS1="${ps}\[\e[0m\] "
}

case ${NEXIMUS_PROMPT:-neximus} in
  ohmyposh)
    # Settings > Terminal > Prompt is "Oh My Posh": its own init, with the theme from Settings when one is set
    if command -v oh-my-posh >/dev/null 2>&1; then
      eval "$(oh-my-posh init bash ${NEXIMUS_OMP_CONFIG:+--config "$NEXIMUS_OMP_CONFIG"})"
    fi
    ;;
  *) PROMPT_COMMAND=__nx_prompt ;;
esac
