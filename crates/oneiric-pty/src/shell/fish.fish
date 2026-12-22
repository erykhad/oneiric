# Marks each command for oneiric's terminal (OSC 133 and 633, as VS Code's
# shell integration does). fish runs this after the user's configuration.
# Newer versions mark their prompts themselves; for older ones, events do.
# The prompt is the user's: nothing here wraps it, so it sees how the last
# command went, and saving it or wrapping it (as a virtual environment does)
# works as ever.
if status is-interactive; and not set -q __oneiric_marked
    set -g __oneiric_marked 1
    status test-feature mark-prompt 2>/dev/null
    or set -g __oneiric_marks_prompts 1

    function __oneiric_prompt --on-event fish_prompt
        set -l folder $PWD
        # MSYS2's paths are its own, which fish would name after this.
        if command -q cygpath
            set folder (cygpath -w $PWD)
            functions -e __fish_update_cwd_osc
        end
        printf '\e]9;9;%s\a' $folder
        set -q __oneiric_marks_prompts; and printf '\e]133;A\a'
    end

    # What was typed, a backslash, semicolon or control character spelled
    # so it cannot end the mark.
    function __oneiric_preexec --on-event fish_preexec
        set -l line (string replace -a '\\' '\\\\' -- $argv[1] \
            | string replace -a ';' '\\x3b' \
            | string replace -ra '[[:cntrl:]]' ' ' \
            | string join '\\x0a')
        test -n "$line"; and printf '\e]633;E;%s\a' "$line"
        set -q __oneiric_marks_prompts; and printf '\e]133;C\a'
    end

    function __oneiric_postexec --on-event fish_postexec
        set -l code $status
        set -q __oneiric_marks_prompts; and printf '\e]133;D;%s\a' $code
    end
end
