# Marks each command for oneiric's terminal (OSC 133 and 633, as VS Code's
# shell integration does). Bash reads this in place of its own init file,
# so it reads the user's first.
if [ -n "$ONEIRIC_SHELL_LOGIN" ]; then
  unset ONEIRIC_SHELL_LOGIN
  [ -r /etc/profile ] && . /etc/profile
  if [ -r ~/.bash_profile ]; then . ~/.bash_profile
  elif [ -r ~/.bash_login ]; then . ~/.bash_login
  elif [ -r ~/.profile ]; then . ~/.profile
  fi
else
  # Where bash has a file for every user, it read that by itself.
  [ -r ~/.bashrc ] && . ~/.bashrc
fi

if [ -z "$__oneiric_marked" ]; then
  __oneiric_marked=1
  __oneiric_ran=

  # What was typed, a backslash, semicolon or control character spelled so
  # it cannot end the mark. The history may leave it out (one that starts
  # with a space, or repeats the last): then its last entry is another, and
  # nothing is said, so what was typed is read off the screen.
  __oneiric_started() {
    local line
    line=$(HISTTIMEFORMAT='' builtin history 1)
    line="${line#"${line%%[![:space:]]*}"}"
    if [ "${line%%[[:space:]]*}" = "$__oneiric_entry" ]; then
      builtin printf '\e]133;C\a'
      return
    fi
    line="${line#*[[:space:]]}"
    line="${line//\\/\\\\}"
    line="${line//;/\\x3b}"
    line="${line//$'\n'/\\x0a}"
    line="${line//[[:cntrl:]]/ }"
    builtin printf '\e]633;E;%s\a\e]133;C\a' "$line"
  }

  __oneiric_prompt() {
    local code=$?
    [ -n "$__oneiric_ran" ] && builtin printf '\e]133;D;%s\a' "$code"
    __oneiric_ran=
    __oneiric_entry=$(HISTTIMEFORMAT='' builtin history 1)
    __oneiric_entry="${__oneiric_entry#"${__oneiric_entry%%[![:space:]]*}"}"
    __oneiric_entry="${__oneiric_entry%%[[:space:]]*}"
    local folder=$PWD
    # Git Bash's paths are its own.
    command -v cygpath >/dev/null 2>&1 && folder=$(cygpath -w "$PWD")
    builtin printf '\e]9;9;%s\a' "$folder"
    # The user's prompt command may have set the prompt again.
    if [[ "$PS1" != *'133;B'* ]]; then
      PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]'
    fi
    return "$code"
  }

  # PS0 runs as a command starts. It came with bash 4.4; before that only
  # prompts are marked. The arithmetic runs in this shell, so it can note
  # that a command ran.
  PS0="${PS0}"'$(__oneiric_started)${__oneiric_nothing[$((__oneiric_ran=1))]}'
  # First, to see how the command went, then the user's, then the prompt.
  __oneiric_code() { __oneiric_last=$?; return "$__oneiric_last"; }
  __oneiric_again() { ( exit "$__oneiric_last" ); }
  if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == 'declare -a'* ]]; then
    PROMPT_COMMAND=(__oneiric_code "${PROMPT_COMMAND[@]}" '__oneiric_again; __oneiric_prompt')
  else
    PROMPT_COMMAND="__oneiric_code${PROMPT_COMMAND:+; ${PROMPT_COMMAND%;}}; __oneiric_again; __oneiric_prompt"
  fi
fi
