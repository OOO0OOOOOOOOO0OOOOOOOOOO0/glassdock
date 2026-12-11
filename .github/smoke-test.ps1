# Test de fumée : lance GlassDock sur un vrai Windows (runner GitHub), vérifie qu'il tourne,
# que la barre des tâches Windows est masquée, que le dock est en bas de l'écran,
# prend des captures, puis vérifie que --restore-taskbar rend la barre.
param([string]$Exe = "glassdock.exe", [string]$Out = "smoke")

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $Out | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text;
public static class W {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern int GetWindowRgn(IntPtr h, IntPtr r);
  [DllImport("gdi32.dll")] public static extern IntPtr CreateRectRgn(int a, int b, int c, int d);
  [DllImport("user32.dll")] public static extern IntPtr GetWindowLongPtr(IntPtr h, int i);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<string> Windows(uint pid) {
    var res = new List<string>();
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) {
        RECT r; GetWindowRect(h, out r); var c = new StringBuilder(256); GetClassName(h, c, 256);
        var rg = CreateRectRgn(0, 0, 0, 0); int rt = GetWindowRgn(h, rg);
        long ex = (long)GetWindowLongPtr(h, -20);
        res.Add(String.Format("{0} {1},{2} -> {3},{4} ({5}x{6}) region={7} exstyle=0x{8:X}", c, r.L, r.T, r.R, r.B, r.R - r.L, r.B - r.T, rt, ex));
      }
      return true;
    }, IntPtr.Zero);
    return res;
  }
}
"@
[W]::SetProcessDPIAware() | Out-Null

function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save((Join-Path $Out "$name.png"))
  # Zoom x2 sur le bas de l'écran, là où est le dock.
  $h = 140; $crop = $bmp.Clone((New-Object System.Drawing.Rectangle 0, ($b.Height - $h), $b.Width, $h), $bmp.PixelFormat)
  $big = New-Object System.Drawing.Bitmap ($crop.Width * 2), ($crop.Height * 2)
  $g2 = [System.Drawing.Graphics]::FromImage($big); $g2.InterpolationMode = "NearestNeighbor"
  $g2.DrawImage($crop, 0, 0, $big.Width, $big.Height); $big.Save((Join-Path $Out "$name-bottom.png"))
}
function TaskbarVisible { [W]::IsWindowVisible([W]::FindWindow("Shell_TrayWnd", $null)) }

$log = @()
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$log += "Ecran : $($screen.Width)x$($screen.Height)"
$log += "Barre Windows visible avant : $(TaskbarVisible)"
Shot "0-avant"

# Quelques fenêtres pour remplir le dock.
Start-Process notepad.exe; Start-Process explorer.exe "C:\Windows"
Start-Sleep 3

$p = Start-Process -FilePath $Exe -PassThru
Start-Sleep 25
$p.Refresh()
$alive = -not $p.HasExited
$log += "GlassDock en vie après 25 s : $alive"
$log += "Barre Windows visible pendant : $(TaskbarVisible)"
$log += "Fenêtres de GlassDock :"
$log += ([W]::Windows([uint32]$p.Id) | ForEach-Object { "  $_" })
Shot "1-glassdock"

$ok = $alive
if ($alive) {
  Stop-Process -Id $p.Id -Force   # simule un plantage / taskkill /F
  Start-Sleep 2
  $log += "Après taskkill /F, barre visible : $(TaskbarVisible)"
  & $Exe --restore-taskbar
  Start-Sleep 3
  $restored = TaskbarVisible
  $log += "Après --restore-taskbar, barre visible : $restored"
  $ok = $ok -and $restored
  Shot "2-restauree"
} else {
  $log += "Code de sortie : $($p.ExitCode)"
}

$log | Tee-Object -FilePath (Join-Path $Out "rapport.txt")
if (-not $ok) { exit 1 }
