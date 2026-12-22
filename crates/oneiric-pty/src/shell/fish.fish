# Marks each command for oneiric's terminal (OSC 133 and 633, as VS Code's
# shell integration does). fish runs this after the user's configuration.
# Its own marks, which newer versions write, are turned off as it starts:
# they do not say where a prompt ends.
if status is-interactive; and not set -q __oneiric_marked
    set -g __oneiric_marked 1

    # What was typed, a backslash, semicolon or control character spelled
    # so it cannot end the mark.
    function __oneiric_preexec --on-event fish_preexec
        set -l line (string replace -a '\\' '\\\\' -- $argv[1] \
            | string replace -a ';' '\\x3b' \
            | string replace -ra '[[:cntrl:]]' ' ' \
            | string join '\\x0a')
        test -n "$line"; and printf '\e]633;E;%s\a' "$line"
        printf '\e]133;C\a'
    end

    function __oneiric_postexec --on-event fish_postexec
        printf '\e]133;D;%s\a' $status
    end

    # The prompt may be another by now (`fish_config prompt choose`).
    function __oneiric_wrap --on-event fish_prompt
        set -g __oneiric_folder $PWD
        # MSYS2's paths are its own.
        command -q cygpath; and set -g __oneiric_folder (cygpath -w $PWD)
        functions fish_prompt | string match -q '*__oneiric_prompt*'; and return
        functions -e __oneiric_prompt
        functions -c fish_prompt __oneiric_prompt
        function fish_prompt
            # Here, as fish says it too, a moment before.
            printf '\e]9;9;%s\a\e]133;A\a' $__oneiric_folder
            __oneiric_prompt
            printf '\e]133;B\a'
        end
    end
end
