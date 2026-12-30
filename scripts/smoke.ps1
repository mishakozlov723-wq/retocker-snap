# Smoke test on the build machine: start the app, open every settings page, take a test shot,
# select an area in the overlay. Screenshots and the app's log end up in the ci-shots branch.
$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L; public int T; public int R; public int B; }
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string c, string t);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, UIntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
}
"@
New-Item -ItemType Directory -Force shots | Out-Null
function Log($s) { $s | Tee-Object -FilePath smoke.txt -Append }
function Shot($n) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.X, $b.Y, 0, 0, $b.Size)
  $bmp.Save("shots/$n.png", [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}
# CPU of the app and its WebView over a few seconds, % of the whole machine, and memory
function Cpu($label, $sec = 5) {
  $names = @('retocker-snap', 'msedgewebview2')
  $a = (Get-Process -Name $names -ErrorAction SilentlyContinue | Measure-Object CPU -Sum).Sum
  Start-Sleep $sec
  $ps = Get-Process -Name $names -ErrorAction SilentlyContinue
  $b = ($ps | Measure-Object CPU -Sum).Sum
  $pct = [math]::Round(($b - $a) / $sec / [Environment]::ProcessorCount * 100, 1)
  $ram = [math]::Round(($ps | Measure-Object WorkingSet64 -Sum).Sum / 1MB)
  $flag = if ($pct -gt 12) { '  <-- HIGH' } else { '' }
  Log "cpu ${label}: $pct% ram $ram MB$flag"
}
function Key($vk, $up) { [W]::keybd_event($vk, 0, $(if ($up) { 2 } else { 0 }), [UIntPtr]::Zero) }
function Vis($t) {
  if ($t -eq 'Retocker Snap — выделение') {
    $native = [W]::FindWindow('Retocker.Snap.NativeStage', 'Retocker Snap — DirectComposition')
    if ($native -ne [IntPtr]::Zero -and [W]::IsWindowVisible($native)) { return $true }
  }
  $h = [W]::FindWindow([NullString]::Value, $t)
  if ($h -eq [IntPtr]::Zero) { 'none' } else { [W]::IsWindowVisible($h) }
}

# The native toolbar has its own small input window above the click-through scene.
# Exercise the thumbnail hit target without sending input to any other application.
function Open-SnapTestEditor([int]$processId) {
  $hw = [IntPtr]::Zero
  while (($hw = [W]::FindWindowEx([IntPtr]::Zero, $hw, 'Retocker.Snap.NativeStage', 'Retocker Snap — DirectComposition')) -ne [IntPtr]::Zero) {
    $ownerId = [uint32]0
    [void][W]::GetWindowThreadProcessId($hw, [ref]$ownerId)
    if ($ownerId -ne $processId -or ![W]::IsWindowVisible($hw)) { continue }
    $box = [W+RECT]::new()
    if (![W]::GetWindowRect($hw, [ref]$box)) { continue }
    $width = $box.R - $box.L
    $height = $box.B - $box.T
    if ($width -lt 200 -or $height -lt 40 -or [math]::Abs($width / $height - 218 / 44) -gt 0.1) { continue }
    $point = [IntPtr](([int]($height / 2) -shl 16) -bor [int]($width * 30 / 218))
    foreach ($message in 0x0201, 0x0202) {
      if (![W]::PostMessageW($hw, $message, [UIntPtr]::Zero, $point)) { throw 'Native thumbnail click failed' }
    }
    Log 'editor: clicked native thumbnail'
    return
  }
  Start-Process $exe -ArgumentList '--test-ed', 'open' | Out-Null
}

$exe = (Resolve-Path "src-tauri/target/release/retocker-snap.exe").Path
Log "exe: $exe ($((Get-Item $exe).Length) bytes)"
$env:RA_DEBUG = '1'
$p = Start-Process $exe -PassThru
Start-Sleep 12
Shot "01-start"
Log "settings visible: $(Vis 'Retocker Snap')"
Cpu 'settings open'

$pages = @('home', 'sel', 'bg', 'help', 'after', 'save', 'text', 'keys', 'hist', 'app')
$i = 10
foreach ($pg in $pages) {
  Start-Process $exe -ArgumentList '--test-page', $pg | Out-Null
  Start-Sleep -Milliseconds 2200
  Shot "$i-page-$pg"; $i++
}

# the overlay: open it, wait for the intro, then select an area from the test hook
Start-Process $exe -ArgumentList '--test-cfg', 'appear=wave' | Out-Null
Start-Process $exe -ArgumentList '--test-cfg', 'toolbar=auto' | Out-Null
Start-Sleep -Milliseconds 400
Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
Start-Sleep -Milliseconds 2500
Log "overlay visible: $(Vis 'Retocker Snap — выделение')"
Shot "30-overlay"
[W]::SetCursorPos(500, 400) | Out-Null; Start-Sleep -Milliseconds 800
Shot "31-hover"
Start-Process $exe -ArgumentList '--test-sel', '200,150,700,420' | Out-Null
Start-Sleep -Milliseconds 1500
Shot "32-selected"
# Enter = copy
[W]::keybd_event(0x0D, 0x1C, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x0D, 0x1C, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 700
Shot "33-after"
Start-Sleep -Milliseconds 1800
Shot "34-card"
Log "card visible: $(Vis 'Retocker Snap — снимок')"
$img = [System.Windows.Forms.Clipboard]::ContainsImage()
Log "clipboard has an image: $img"

# the round menu: switch it on, select an area, look at it, close it, switch back
Start-Process $exe -ArgumentList '--test-cfg', 'toolbar=radial' | Out-Null
Start-Sleep -Milliseconds 800
Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
Start-Sleep -Milliseconds 2200
Start-Process $exe -ArgumentList '--test-sel', '300,200,640,380' | Out-Null
Start-Sleep -Milliseconds 1600
Shot "37-radial"
Log "radial: card visible $(Vis 'Retocker Snap — снимок') (should be False)"
[W]::keybd_event(0x1B, 0x01, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x1B, 0x01, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 900
Shot "38-radial-closed"
Log "overlay after Esc: $(Vis 'Retocker Snap — выделение')"
Start-Process $exe -ArgumentList '--test-cfg', 'toolbar=auto' | Out-Null
Start-Sleep -Milliseconds 500

# the capsule: the selection flows into a pill; the screen must be dimmed right away
Start-Process $exe -ArgumentList '--test-cfg', 'frameW=0.5' -Wait
Start-Process $exe -ArgumentList '--test-cfg', 'toolbar=capsule' | Out-Null
Start-Sleep -Milliseconds 800
Shot "39a-undimmed"
Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
Start-Sleep -Milliseconds 2200
Shot "39a-dim-idle"
Start-Process $exe -ArgumentList '--test-sel', '300,200,640,380' | Out-Null
# frames while the selection flows into the capsule: nothing inside may appear piece by piece
$t0 = Get-Date
for ($k = 0; $k -lt 14; $k++) { Shot ("39f-{0:D2}" -f $k) }
Log "capsule burst: 14 frames in $([math]::Round(((Get-Date) - $t0).TotalMilliseconds)) ms"
Start-Sleep -Milliseconds 400
Shot "39-capsule"
[W]::SetCursorPos(5, 5) | Out-Null; Start-Sleep -Milliseconds 1200
Shot "39c-capsule-mouse-away"
Log "capsule with the mouse away: overlay visible $(Vis 'Retocker Snap — выделение')"
Cpu 'capsule up' 2
Log "capsule: card visible $(Vis 'Retocker Snap — снимок') (should be False)"
Log "capsule: clipboard has an image: $([System.Windows.Forms.Clipboard]::ContainsImage())"
[W]::keybd_event(0x1B, 0x01, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x1B, 0x01, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 900
Log "capsule: overlay after Esc: $(Vis 'Retocker Snap — выделение')"

# the editor: the capsule thumbnail flows into it, nothing inside may appear piece by piece
Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
Start-Sleep -Milliseconds 2200
Start-Process $exe -ArgumentList '--test-sel', '300,200,640,380' | Out-Null
Start-Sleep -Milliseconds 1300
Shot "40-capsule-before-editor"
Open-SnapTestEditor $p.Id
$t0 = Get-Date
for ($k = 0; $k -lt 14; $k++) { Shot ("41e-{0:D2}" -f $k) }
Log "editor open burst: 14 frames in $([math]::Round(((Get-Date) - $t0).TotalMilliseconds)) ms"
Start-Sleep -Milliseconds 500
Shot "41-editor"
# On the isolated CI desktop, use the actual Windows mouse path before the
# deterministic DOM test. Refuse to inject a press into another window.
if ($env:GITHUB_ACTIONS -eq 'true') {
  $ed = [W]::FindWindow([NullString]::Value, 'Retocker Snap — выделение')
  $owner = [uint32]0
  [void][W]::GetWindowThreadProcessId($ed, [ref]$owner)
  $bounds = [W+RECT]::new()
  if ($owner -ne $p.Id -or ![W]::IsWindowVisible($ed) -or ![W]::GetWindowRect($ed, [ref]$bounds)) { throw 'Editor window not visible' }
  $cx = [int](($bounds.R + $bounds.L) / 2)
  $cy = [int](($bounds.B + $bounds.T) / 2)
  [void][W]::SetCursorPos($cx - 80, $cy)
  Start-Sleep -Milliseconds 100
  if ([W]::GetForegroundWindow() -ne $ed) { throw 'Editor does not have foreground focus' }
  Shot "41a-before-brush"
  try {
    [W]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
    foreach ($dx in 0..20) {
      [void][W]::SetCursorPos(($cx - 80 + 8*$dx), ($cy + $dx))
      Start-Sleep -Milliseconds 15
    }
  } finally { [W]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero) }
  Start-Sleep -Milliseconds 350
  # JS can finish a complete stroke while Windows still shows an old frame.
  # Compare pixels from the displayed desktop, including the undo below.
  Shot "41b-after-brush"
  Start-Process $exe -ArgumentList '--test-ed', 'release' -Wait
  Start-Sleep -Milliseconds 1250
  Shot "41c-after-undo"
  $a = [Drawing.Bitmap]::new((Resolve-Path 'shots/41a-before-brush.png').Path)
  $b = [Drawing.Bitmap]::new((Resolve-Path 'shots/41b-after-brush.png').Path)
  $c = [Drawing.Bitmap]::new((Resolve-Path 'shots/41c-after-undo.png').Path)
  $marked = 0
  $restored = 0
  try {
    for ($x = $cx-67; $x -lt $cx+67; $x++) {
      for ($y = $cy-8; $y -lt $cy+28; $y++) {
        $p0 = $a.GetPixel($x,$y)
        $p1 = $b.GetPixel($x,$y)
        if ($p1.R -lt 210 -or $p1.G -gt 140 -or $p1.B -gt 140) { continue }
        if ([Math]::Abs($p0.R-$p1.R)+[Math]::Abs($p0.G-$p1.G)+[Math]::Abs($p0.B-$p1.B) -lt 65) { continue }
        $marked++
        $p2 = $c.GetPixel($x,$y)
        if ([Math]::Abs($p0.R-$p2.R)+[Math]::Abs($p0.G-$p2.G)+[Math]::Abs($p0.B-$p2.B) -lt 25) { $restored++ }
      }
    }
  } finally { $a.Dispose(); $b.Dispose(); $c.Dispose() }
  Log "editor: on-screen stroke pixels=$marked restored=$restored"
  if ($marked -lt 48 -or $restored -lt $marked * .8) { throw 'Editor stopped presenting the brush or undo to Windows' }
}
Start-Process $exe -ArgumentList '--test-ed', 'draw' | Out-Null
Start-Sleep -Milliseconds 3200
Shot "42-editor-draw"
Start-Process $exe -ArgumentList '--test-ed', 'sel' | Out-Null
Start-Sleep -Milliseconds 1800
Shot "42b-editor-select"
Start-Process $exe -ArgumentList '--test-ed', 'pick' | Out-Null
Start-Sleep -Milliseconds 1400
Shot "42c-editor-pick"
Start-Process $exe -ArgumentList '--test-ed', 'crop' | Out-Null
Start-Sleep -Milliseconds 2200
Shot "43-editor-crop"
Start-Process $exe -ArgumentList '--test-ed', 'undo' | Out-Null
Start-Sleep -Milliseconds 1600
Shot "44-editor-undo"
Start-Process $exe -ArgumentList '--test-ed', 'redo' | Out-Null
Start-Sleep -Milliseconds 1600
Start-Process $exe -ArgumentList '--test-ed', 'close' | Out-Null
$t0 = Get-Date
for ($k = 0; $k -lt 12; $k++) { Shot ("45c-{0:D2}" -f $k) }
Log "editor close burst: 12 frames in $([math]::Round(((Get-Date) - $t0).TotalMilliseconds)) ms"
Start-Sleep -Milliseconds 500
Shot "46-capsule-after-editor"
$ci = [System.Windows.Forms.Clipboard]::GetImage()
if ($ci) { Log "editor: clipboard image $($ci.Width)x$($ci.Height)" } else { Log "editor: clipboard has no image" }
Log "editor: overlay visible $(Vis 'Retocker Snap — выделение')"
[W]::keybd_event(0x1B, 0x01, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x1B, 0x01, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 900
Log "editor: overlay after Esc: $(Vis 'Retocker Snap — выделение')"

# Capture six times without Esc, including with auto-hide disabled. Visibility
# alone is not enough here: it could be the previous capsule still on screen.
Start-Process $exe -ArgumentList '--test-cfg', 'appear=wave' | Out-Null
Start-Process $exe -ArgumentList '--test-cfg', 'appearMs=300' | Out-Null
Start-Process $exe -ArgumentList '--test-cfg', 'capSec=0' -Wait
Start-Sleep -Milliseconds 500
$logf = Join-Path $env:LOCALAPPDATA "com.retocker.snap\logs\retocker-snap.log"
function SelectionCount {
  @(Select-String -Path $logf -Pattern 'native frame=\d+ renderer=dcomp |ready_ack_ms=').Count
}
$burst = 0
foreach ($gap in 0, 60, 120, 0, 350, 520) {
  $previous = SelectionCount
  $timer = [Diagnostics.Stopwatch]::StartNew()
  Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
  while ((SelectionCount) -le $previous -and $timer.ElapsedMilliseconds -lt 4000) { Start-Sleep -Milliseconds 15 }
  $shown = $timer.ElapsedMilliseconds
  if ((SelectionCount) -le $previous -or (Vis 'Retocker Snap — выделение') -ne $true) { throw 'Burst capture did not open' }
  Start-Sleep -Milliseconds $gap
  Start-Process $exe -ArgumentList '--test-sel', '180,116,720,426' | Out-Null
  Start-Sleep -Milliseconds 750
  if ((Vis 'Retocker Snap — выделение') -ne $true) { throw 'Burst capture disappeared' }
  $burst++
  Shot "burst-$burst"
  $img = [System.Windows.Forms.Clipboard]::GetImage()
  if (!$img -or $img.Width -ne 720 -or $img.Height -ne 426) { throw 'Wrong burst clipboard size' }
  # The capsule is centered over this static region. It must not be baked into the next capture.
  $sample = foreach ($x in 280..440) { $img.GetPixel($x,213).ToArgb() }
  $img.Dispose()
  if ($burst -eq 1) { $baseline = $sample }
  if (@(0..160 | Where-Object { $sample[$_] -ne $baseline[$_] }).Count -gt 40) { throw 'Capsule visible in repeated capture' }
  Log "burst $burst opened in $shown ms, selected after $gap ms"
}
# The previous area must be captured on its own, without opening the overlay.
[System.Windows.Forms.Clipboard]::Clear()
Start-Process $exe -ArgumentList '--test-shot', 'last' | Out-Null
$timer = [Diagnostics.Stopwatch]::StartNew()
do {
  Start-Sleep -Milliseconds 100
  $lastImage = [System.Windows.Forms.Clipboard]::GetImage()
} while (!$lastImage -and $timer.ElapsedMilliseconds -lt 4000)
if (!$lastImage -or $lastImage.Width -ne 720 -or $lastImage.Height -ne 426) { throw 'Last area has incorrect clipboard dimensions' }
$lastImage.Dispose()
if ((Vis 'Retocker Snap — выделение') -eq $true) { throw 'Unexpected overlay on quick capture' }
Log 'quick: previous area 720x426 copied without overlay'
Start-Process $exe -ArgumentList '--test-cfg', 'capSec=3' -Wait
Start-Process $exe -ArgumentList '--test-cfg', 'capPos=bottom' | Out-Null
Start-Sleep -Milliseconds 600
Start-Process $exe -ArgumentList '--test-shot', 'full' | Out-Null
Start-Sleep -Milliseconds 2400
Shot "39b-capsule-full"
Log "capsule full: overlay visible $(Vis 'Retocker Snap — выделение')"
[W]::keybd_event(0x1B, 0x01, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x1B, 0x01, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 900
Start-Process $exe -ArgumentList '--test-cfg', 'capPos=place' | Out-Null
Start-Sleep -Milliseconds 400
# Also verify the compatibility renderer. Its shared crop transport and JS
# animation traces are deliberately absent from the normal native flight.
Start-Process $exe -ArgumentList '--test-cfg', 'nativeStroke=false' -Wait
foreach ($attempt in 1, 2) {
  Start-Process $exe -ArgumentList '--test-shot', 'area' | Out-Null
  Start-Sleep -Milliseconds 1800
  Start-Process $exe -ArgumentList '--test-sel', '180,116,720,426' -Wait
  Start-Sleep -Milliseconds 1300
  Key 0x1B $false; Start-Sleep -Milliseconds 60; Key 0x1B $true
  Start-Sleep -Milliseconds 900
}
Start-Process $exe -ArgumentList '--test-cfg', 'nativeStroke=true' -Wait
Start-Process $exe -ArgumentList '--test-cfg', 'toolbar=auto' | Out-Null
Start-Sleep -Milliseconds 500

# full screen straight away
Start-Process $exe -ArgumentList '--test-shot', 'full' | Out-Null
Start-Sleep -Milliseconds 3000
Shot "35-full"
[W]::keybd_event(0x1B, 0x01, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [W]::keybd_event(0x1B, 0x01, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 900
# Win+Shift+S must open Snap instead of the Windows tool
Key 0x5B $false; Key 0x10 $false; Start-Sleep -Milliseconds 40; Key 0x53 $false; Start-Sleep -Milliseconds 40; Key 0x53 $true; Key 0x10 $true; Key 0x5B $true
Start-Sleep -Milliseconds 2200
Shot "35w-winshifts"
Log "win+shift+s: overlay visible $(Vis 'Retocker Snap — выделение')"
Key 0x1B $false; Start-Sleep -Milliseconds 40; Key 0x1B $true
Start-Sleep -Milliseconds 900
Log "after all flows: overlay visible $(Vis 'Retocker Snap — выделение') (should be False)"
Cpu 'idle in tray'
Start-Process $exe -ArgumentList '--test-page', 'hist' | Out-Null
Start-Sleep -Milliseconds 2000
Shot "36-history"

$logf = Join-Path $env:LOCALAPPDATA "com.retocker.snap\logs\retocker-snap.log"
Log "---- app log"
if (Test-Path $logf) { Get-Content $logf | ForEach-Object { Log $_ } } else { Log "no log at $logf" }
# The current Windows runner supports shared buffers. A silent fallback here
# would pass a visual test while regressing capture latency.
$trace = Get-Content $logf -Raw
if ($trace -notmatch 'path=shared reuse=1') { throw 'No acknowledged shared frame was reused' }
if ($trace -notmatch 'dib_reuse=1 retried=0') { throw 'Desktop bitmap was never reused' }
if ($trace -notmatch 'present_us=\d+ focus_us=\d+ focus_fallback=[01] focused=1') { throw 'No foreground selection window' }
foreach ($via in 'settled', 'raf') {
  if ($trace -notmatch "paint_wait_ms=\d+ ready_ack_ms=\d+ via=$via") { throw "Missing selection paint for $via" }
}
if ($trace -notmatch 'quick frame \d+ size=720x426 ') { throw 'Quick capture did not use an isolated region' }
if ([regex]::Matches($trace, 'capsule repeat frame=\d+ kind=area ').Count -lt 5 -or $trace -notmatch 'capsule repeat frame=\d+ kind=last ') { throw 'Capsule handoff missing' }
if ($trace -match 'grab failed:|overlay did not answer:') { throw 'Capture failed or timed out' }
if ($trace -match 'native frame=\d+ renderer=dcomp ') {
  if ($trace -notmatch 'native frame=\d+ renderer=dcomp [^\r\n]*scene_us=\d+ layers_us=\d+ upload_us=\d+ first_commit_us=\d+') { throw 'Native selection stage timings missing' }
  if ($trace -notmatch 'selection frame=\d+ capture_to_dwm_ms=\d+ flush_us=\d+ ok=1') { throw 'No compositor tick after selection' }
  if ($trace -match 'native stroke frame=\d+ fallback=') { throw 'Native stroke failed' }
  if ($trace -notmatch 'native stroke frame=(\d+) flight=[01] full=0 resume=0 submit_us=\d+[^\r\n]*[\s\S]*?native stroke frame=\1 ready_ms=') { throw 'Native capsule did not become ready' }
  if ($trace -notmatch 'native stroke frame=\d+ flight=0 full=0 resume=1 ') { throw 'Editor did not return to native capsule' }
  if ($trace -notmatch 'native stroke frame=\d+ flight=[01] full=1 resume=0 ') { throw 'No full-screen native capsule' }
  if ($trace -notmatch 'path=shared reuse=1 size=720x426 region=1') { throw 'Native selection did not send the exact crop' }
  # A visible HWND can still have an opaque desktop above every other visual.
  # Compare the same settings page before and after the native tint appears.
  $before = [Drawing.Bitmap]::new((Resolve-Path 'shots/39a-undimmed.png').Path)
  $after = [Drawing.Bitmap]::new((Resolve-Path 'shots/39a-dim-idle.png').Path)
  try {
    $darkened = 0
    $samples = 0
    for ($y=20; $y -lt $before.Height-20; $y+=17) {
      for ($x=20; $x -lt $before.Width-20; $x+=17) {
        $light = $before.GetPixel($x,$y).GetBrightness()
        if ($light -lt 0.05) { continue }
        $samples++
        if ($after.GetPixel($x,$y).GetBrightness() -lt $light * 0.92) { $darkened++ }
      }
    }
    Log "native dim: $darkened of $samples pixels darkened"
    if (!$samples -or $darkened -lt $samples * 0.4) { throw 'Native tint is hidden' }
  } finally { $before.Dispose(); $after.Dispose() }
} elseif ($trace -notmatch 'native frame=\d+ fallback=') { throw 'No native selection attempt' }
if ($trace -notmatch 'editor open 640x380') { throw 'Editor did not open on the selected crop' }
if ($trace -match 'editor prime frame=' -or $trace -notmatch 'ovl frame \d+ capture_to_show_ms=[^\r\n]+layered=0') { throw 'Expected native WebView presentation' }
if ($env:GITHUB_ACTIONS -eq 'true' -and $trace -notmatch 'test_ed release: Windows stroke and lost release ok') { throw 'Lost mouse release in editor' }
if ($env:GITHUB_ACTIONS -eq 'true' -and $trace -notmatch 'test_ed PNG fallback ok') { throw 'Editor PNG fallback failed' }
if ($trace -match 'commit_error=|overlay rescue frame=|editor output .*failed=1') { throw 'Editor recovery triggered during normal use' }
if ($trace -notmatch 'editor motion frame=[1-9]\d* stage=open result=ok [^\r\n]*worst_frame=\d+ over32=\d+') { throw 'Missing real editor opening animation' }
if ($trace -match 'editor (output|ready|perf) frame=0\b') { throw 'Editor preparation leaked into a capture' }
if ($trace -notmatch 'editor ready frame=\d+ open_ms=[\d.]+ total_ms=[\d.]+ buffers_mb=') { throw 'Editor did not reveal the canvas' }
if ($trace -notmatch 'test_ed draw: 6 steps' -or $trace -notmatch 'editor perf frame=\d+ frames=[1-9]') { throw 'Editor did not draw or report its timing' }
if ($trace -notmatch 'editor output frame=\d+ action=copy path=(binary|json) ' -or $trace -notmatch 'editor copy 538x236') { throw 'Editor did not copy the edited crop' }
if ($trace -match 'editor frame=\d+ (failed|open_timeout)|editor output .* failed=1') { throw 'Editor failed or timed out' }
foreach ($phase in 'wave', 'stroke-in', 'stroke-out') {
  if ($trace -notmatch "anim frame=\d+ phase=$phase .*max_ms=") { throw "Missing animation trace for $phase" }
}
if ($p.HasExited) { Log "APP EXITED, code $($p.ExitCode)"; exit 1 }
Stop-Process -Id $p.Id -Force
Start-Sleep 2

# the installer: a copy named «…Setup…» opens the installer window. Only look at it, do not install.
$tmp = Join-Path $env:TEMP 'snap-setup-test'
New-Item -ItemType Directory -Force $tmp | Out-Null
$setup = Join-Path $tmp 'Retocker-Snap-Setup.exe'
Copy-Item $exe $setup -Force
$sp = Start-Process $setup -PassThru
Start-Sleep 7
Shot "40-setup"
Log "installer visible: $(Vis 'Установка Retocker Snap')"
if (-not $sp.HasExited) { Stop-Process -Id $sp.Id -Force }
Log "ok"
