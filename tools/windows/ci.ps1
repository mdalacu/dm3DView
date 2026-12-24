# Tries bin/program/dm3DView.exe and bin/tests/*.exe on a real Windows, for what Wine cannot tell.
# Writes pictures and reports to report/. Started by .github/workflows/windows.yml.
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path bin/program/dm3DView.exe).Path
$model = (Resolve-Path examples/flange.step).Path
$out = (New-Item -ItemType Directory -Force report).FullName
$script:failed = 0

function Say($ok, $what) {
    if (-not $ok) { $script:failed++ }
    $line = "$(if ($ok) { 'ok  ' } else { 'FAIL' })  $what"
    Write-Host $line
    Add-Content "$out/summary.txt" $line
}

# Runs a program to its end, at most $seconds; returns its exit code, its output in $name.txt.
function Run($file, $arguments, $name, $seconds = 60) {
    $p = Start-Process $file -ArgumentList $arguments -PassThru -NoNewWindow `
        -RedirectStandardOutput "$out/$name.txt" -RedirectStandardError "$out/$name.err.txt"
    $null = $p.Handle   # or the exit code is lost
    if (-not $p.WaitForExit($seconds * 1000)) { $p.Kill($true); return 'too slow' }
    return $p.ExitCode
}

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Picture($name) {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = [System.Drawing.Bitmap]::new($b.Width, $b.Height)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $bmp.Save("$out/$name.png")
    $g.Dispose(); $bmp.Dispose()
}

Add-Type -Namespace Win -Name Mouse -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out Rect r);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint what, int x, int y, uint data, UIntPtr extra);
'@
# Clicks that far from the corner of the window, as a hand would: move, press, let go.
function Click($window, $x, $y) {
    $r = New-Object Win.Mouse+Rect
    $null = [Win.Mouse]::GetWindowRect($window, [ref]$r)
    $null = [Win.Mouse]::SetCursorPos($r.Left + $x, $r.Top + $y); Start-Sleep -Milliseconds 400
    [Win.Mouse]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 100
    [Win.Mouse]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}

# Waits until $test holds, at most $seconds.
function Until($seconds, $test) {
    for ($i = 0; $i -lt $seconds * 4; $i++) { if (& $test) { return $true }; Start-Sleep -Milliseconds 250 }
    return $false
}

Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version | Out-File "$out/system.txt"
Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion | Out-File -Append "$out/system.txt"
Get-Content "$out/system.txt"

# --- tests and reading a file
foreach ($t in Get-ChildItem bin/tests/*.exe) {
    $code = Run $t.FullName '--color=never' $t.BaseName
    Say ($code -eq 0) "tests $($t.BaseName): exit $code, $((Select-String 'test result' "$out/$($t.BaseName).txt").Line)"
}
$code = Run $exe "--check `"$model`"" 'check'
$line = Get-Content -Raw "$out/check.txt"
Say ($code -eq 0 -and $line -match '^ok .* 2252 tri .* vol 55\.69 cm3  open 0 ') "--check: $line"

# --- drawing, with what the program chooses by itself and with DirectX 12 alone
foreach ($b in 'default', 'dx12') {
    if ($b -eq 'default') { $env:WGPU_BACKEND = $null } else { $env:WGPU_BACKEND = $b }
    $code = Run $exe "`"$model`" --section Y,0.5 --screenshot `"$out/draw-$b.png`"" "draw-$b"
    $size = (Get-Item "$out/draw-$b.png" -ErrorAction SilentlyContinue).Length
    Say ($code -eq 0 -and $size -gt 100000) "drawing, $b`: exit $code, picture of $size bytes"
}
$env:WGPU_BACKEND = $null

# --- what Explorer shows
$v = (Get-Item $exe).VersionInfo
Say ($v.ProductName -eq 'dm3DView' -and $v.FileVersion) "version $($v.FileVersion), $($v.LegalCopyright)"
[System.Drawing.Icon]::ExtractAssociatedIcon($exe).ToBitmap().Save("$out/icon.png")

# --- the window, then a file chosen in the dialog
$p = Start-Process $exe -PassThru
$shown = Until 30 { $p.Refresh(); $p.HasExited -or $p.MainWindowTitle -ne '' }
Start-Sleep 3
$p.Refresh()
Say ($shown -and -not $p.HasExited) "window: '$($p.MainWindowTitle)'"
Picture 'window-start'
if (-not $p.HasExited) {
    $shell = New-Object -ComObject WScript.Shell
    Click $p.MainWindowHandle 50 54   # the button Open
    $dialog = Until 15 { $shell.AppActivate('Open a 3D model') }
    Start-Sleep 3
    Picture 'window-dialog'
    Say $dialog 'the file dialog opens'
    [System.Windows.Forms.SendKeys]::SendWait('%n')   # to the field for the name
    Start-Sleep 1
    Set-Clipboard $model   # typed, a letter may get lost while the field makes suggestions
    [System.Windows.Forms.SendKeys]::SendWait('^v')
    Start-Sleep 1
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    $opened = Until 20 { $p.Refresh(); $p.MainWindowTitle -like 'flange.step*' }
    Start-Sleep 2
    Picture 'window-model'
    Say $opened "the chosen file opens: '$($p.MainWindowTitle)'"
    # At rest the program must not work.
    $p.Refresh(); $before = $p.TotalProcessorTime; Start-Sleep 5; $p.Refresh()
    $busy = ($p.TotalProcessorTime - $before).TotalSeconds
    Say ($busy -lt 0.5) "at rest: $busy s of work in 5 s"
    $null = $p.CloseMainWindow()
    Say ($p.WaitForExit(10000)) 'closes'
    Say (Test-Path "$env:APPDATA/dm3dview/state.json") 'remembers its settings in %APPDATA%'
}

if ($script:failed) { throw "$($script:failed) failed" }
