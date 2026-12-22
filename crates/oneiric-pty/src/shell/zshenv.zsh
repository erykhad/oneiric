# Marks each command for oneiric's terminal (OSC 133 and 633, as VS Code's
# shell integration does). zsh reads this in place of the user's .zshenv,
# since ZDOTDIR names the folder it is in. That is put back first, so zsh
# reads every other file of the user's by itself.
if [[ -n "${ONEIRIC_ZDOTDIR+set}" ]]; then
  builtin export ZDOTDIR="$ONEIRIC_ZDOTDIR"
  builtin unset ONEIRIC_ZDOTDIR
else
  builtin unset ZDOTDIR
  # The system's file may choose a folder where none is set, which one was
  # as it was read.
  for __oneiric_file in /etc/zshenv /etc/zsh/zshenv; do
    if [[ -r $__oneiric_file && "$(<$__oneiric_file)" == *ZDOTDIR* ]]; then
      builtin source $__oneiric_file
    fi
  done
  builtin unset __oneiric_file
fi
if [[ -r "${ZDOTDIR-$HOME}/.zshenv" ]]; then
  builtin source "${ZDOTDIR-$HOME}/.zshenv"
fi

if [[ -o interactive && -z "$__oneiric_marked" ]]; then
  __oneiric_marked=1
  __oneiric_ran=

  # What was typed, a backslash, semicolon or control character spelled so
  # it cannot end the mark. zsh does not say what its history leaves out:
  # that is read off the screen.
  __oneiric_preexec() {
    builtin emulate -L zsh -o extended_glob
    __oneiric_ran=1
    local line="$1"
    line="${line//\\/\\\\}"
    line="${line//;/\\x3b}"
    line="${line//$'\n'/\\x0a}"
    line="${line//[[:cntrl:]]/ }"
    if [[ -n "$line" ]]; then
      builtin print -rn -- $'\e]633;E;'"$line"$'\a'
    fi
    builtin print -n '\e]133;C\a'
  }

  # A prompt that is set again each time loses its marks.
  __oneiric_wrap() {
    [[ "$PS1" == *'133;B'* ]] && builtin return 1
    PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
  }

  __oneiric_precmd() {
    local code=$?
    builtin emulate -L zsh
    if [[ -n "$__oneiric_ran" ]]; then
      builtin print -n "\e]133;D;$code\a"
    fi
    __oneiric_ran=
    local folder="$PWD"
    # MSYS2's paths are its own.
    if (( $+commands[cygpath] )); then
      folder="$(cygpath -w "$PWD")"
    fi
    builtin print -rn -- $'\e]9;9;'"$folder"$'\a'
    # Last, after what sets the prompt. Those that came later run after it
    # this once; the line editor makes up for that as it starts.
    if [[ "$precmd_functions[-1]" != __oneiric_precmd ]]; then
      precmd_functions=(${precmd_functions:#__oneiric_precmd} __oneiric_precmd)
      if (( $+widgets[zle-line-init] )); then
        builtin zle -A zle-line-init __oneiric_users_line_init
      fi
      builtin zle -N zle-line-init __oneiric_line_init
    fi
    __oneiric_wrap
    builtin return 0
  }

  # Once, then the user's own again; or, wrapped by a widget that came
  # later, from within it, where the user's own still has to run each time.
  __oneiric_line_init() {
    local users=__oneiric_users_line_init
    if [[ "$widgets[zle-line-init]" == user:__oneiric_line_init ]]; then
      if (( $+widgets[$users] )); then
        builtin zle -A $users zle-line-init
        builtin zle -D $users
        users=zle-line-init
      else
        builtin zle -D zle-line-init
      fi
    fi
    if (( $+widgets[$users] )); then
      builtin zle $users -- "$@"
    fi
    __oneiric_wrap && builtin zle reset-prompt
    builtin return 0
  }

  builtin typeset -ga precmd_functions preexec_functions
  precmd_functions+=(__oneiric_precmd)
  preexec_functions+=(__oneiric_preexec)
fi
