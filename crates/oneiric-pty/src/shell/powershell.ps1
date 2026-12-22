# Marks each command for oneiric's terminal (OSC 133 and 633, as VS Code's
# shell integration does): where the prompt starts and ends, what was typed,
# when it starts and how it ended. Runs after the user's profile and keeps
# its prompt. No double quotes: this is passed on a command line.
if (-not $Global:__oneiric) {
  $Global:__oneiric = @{ Prompt = $function:prompt; ReadLine = $function:PSConsoleHostReadLine; Ran = $false }
  function Global:__OneiricMark([string]$body) { [string][char]27 + ']' + $body + [char]7 }
  function Global:prompt {
    $ok = $?
    $code = $Global:LASTEXITCODE
    $marks = ''
    if ($Global:__oneiric.Ran) {
      $exit = 0
      if (-not $ok) {
        $last = Get-History -Count 1
        $own = $Error.Count -gt 0 -and $last -and $Error[0].InvocationInfo.HistoryId -eq $last.Id
        $exit = if ($own -or -not $code) { 1 } else { $code }
      }
      $marks += __OneiricMark ('133;D;' + $exit)
      $Global:__oneiric.Ran = $false
    }
    if ($PWD.Provider.Name -eq 'FileSystem') { $marks += __OneiricMark ('9;9;' + $PWD.ProviderPath) }
    $marks += __OneiricMark '133;A'
    $text = & $Global:__oneiric.Prompt
    if (-not $text) { $text = ' ' }
    $Global:LASTEXITCODE = $code
    $marks + ($text -join '') + (__OneiricMark '133;B')
  }
  if ($Global:__oneiric.ReadLine) {
    function Global:PSConsoleHostReadLine {
      $line = & $Global:__oneiric.ReadLine
      if ($line -and $line.Trim()) {
        $typed = [regex]::Replace($line, '[\\;\x00-\x1f]', { param($m) $c = [int][char]$m.Value; if ($c -eq 92) { '\\' } else { '\x{0:x2}' -f $c } })
        [Console]::Write((__OneiricMark ('633;E;' + $typed)) + (__OneiricMark '133;C'))
        $Global:__oneiric.Ran = $true
      }
      $line
    }
  }
}
