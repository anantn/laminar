# A window on the Windows host that moves its own mouse through the cursor
# kinds while a viewer watches: each for 2 s, then hidden, then held (hidden
# and caught like a game's), then free again. Logs what it showed when.
param([string]$Log = "$HOME\laminar-test\mac-cursor\tour.txt")
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$f = New-Object Windows.Forms.Form
$f.FormBorderStyle = 'None'; $f.WindowState = 'Maximized'; $f.TopMost = $true; $f.BackColor = 'White'
$kinds = [ordered]@{ arrow='Default'; hand='Hand'; text='IBeam'; resize_we='SizeWE'; resize_ns='SizeNS'; resize_nwse='SizeNWSE';
  resize_nesw='SizeNESW'; move='SizeAll'; busy='WaitCursor'; not_allowed='No'; crosshair='Cross'; working='AppStarting'; help='Help' }
$panels = @(); $i = 0
foreach ($k in $kinds.Keys) {
  $p = New-Object Windows.Forms.Panel
  $p.Size = New-Object Drawing.Size(260, 200); $p.Location = New-Object Drawing.Point((40 + ($i % 6) * 300), (60 + [math]::Floor($i / 6) * 240))
  $p.BackColor = if ($k -eq 'text') { 'Black' } else { [Drawing.Color]::FromArgb(235, 235, 235) }
  $p.Cursor = [Windows.Forms.Cursors]::($kinds[$k]); $p.Tag = $k
  $l = New-Object Windows.Forms.Label; $l.Text = $k; $l.AutoSize = $true; $l.Font = New-Object Drawing.Font('Segoe UI', 14); $p.Controls.Add($l)
  $f.Controls.Add($p); $panels += $p; $i++
}
# The text bar once more over white, where an inverting one turns dark.
$w = New-Object Windows.Forms.Panel; $w.Size = New-Object Drawing.Size(260, 200); $w.Location = New-Object Drawing.Point(40, 780)
$w.BackColor = 'White'; $w.BorderStyle = 'FixedSingle'; $w.Cursor = [Windows.Forms.Cursors]::IBeam; $w.Tag = 'text_on_white'
$f.Controls.Add($w); $panels += $w
$steps = New-Object System.Collections.ArrayList
foreach ($p in $panels) { [void]$steps.Add(@($p.Tag, $p)) }
[void]$steps.Add(@('hidden', $panels[0])); [void]$steps.Add(@('held', $panels[0])); [void]$steps.Add(@('free_again', $panels[1]))
$n = 0; $out = New-Object System.Collections.ArrayList
$t = New-Object Windows.Forms.Timer; $t.Interval = 2000
$t.Add_Tick({
  if ($script:n -gt 0) {
    $prev = $steps[$script:n - 1][0]
    if ($prev -eq 'hidden') { [Windows.Forms.Cursor]::Show() }
    if ($prev -eq 'held') { [Windows.Forms.Cursor]::Clip = [Drawing.Rectangle]::Empty; [Windows.Forms.Cursor]::Show() }
  }
  if ($script:n -ge $steps.Count) { $t.Stop(); $f.Close(); return }
  $name, $p = $steps[$script:n]
  $c = $p.PointToScreen((New-Object Drawing.Point(130, 120)))
  [Windows.Forms.Cursor]::Position = $c
  if ($name -eq 'hidden') { [Windows.Forms.Cursor]::Hide() }
  if ($name -eq 'held') { [Windows.Forms.Cursor]::Hide(); [Windows.Forms.Cursor]::Clip = New-Object Drawing.Rectangle($c.X, $c.Y, 1, 1) }
  [void]$out.Add(('{0:F3} {1}' -f ([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() / 1000.0), $name))
  $script:n++
})
$f.Add_Shown({ $f.Activate(); $t.Start() })
[Windows.Forms.Application]::Run($f)
$out | Set-Content $Log
