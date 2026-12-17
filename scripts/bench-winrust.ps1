# measures winrust.exe multi-call modes: shell = rs-shell, search = rs, explorer = rust-explorer.
# Run from the repo root (any non-admin PowerShell):
#   powershell -ExecutionPolicy Bypass -File scripts\bench-winrust.ps1 [shell|search|explorer]
# Launches, lets the window settle, samples WS / Private Bytes / GDI+USER handles, kills the process.
param(
    [ValidateSet('shell','search','explorer','all')][string]$mode = 'all',
    # repo root when the script is staged outside the checkout (e.g. a Temp copy driving a WSL tree)
    [string]$Root = ''
)
if (-not $Root) { $Root = Split-Path $PSScriptRoot }
$winrust = Join-Path $root 'target\x86_64-pc-windows-gnu\release\winrust.exe'
if (-not (Test-Path $winrust)) { Write-Error "winrust.exe not found: $winrust"; exit 1 }
Add-Type -Namespace W -Name G -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern uint GetGuiResources(System.IntPtr h, uint uiFlags);
'@
$targets = @(
    @{ mode = 'shell';    stem = 'rs-shell' },
    @{ mode = 'search';   stem = 'rs' },
    @{ mode = 'explorer'; stem = 'rust-explorer' }
) | Where-Object { $mode -eq 'all' -or $_.mode -eq $mode }
foreach ($t in $targets) {
    $p = Start-Process -FilePath $winrust -ArgumentList $t.stem -PassThru
    Start-Sleep -Seconds 6
    $p.Refresh()
    if ($p.HasExited) { "{0,-9}: EXITED code {1}" -f $t.mode, $p.ExitCode; continue }
    $gdi = [W.G]::GetGuiResources($p.Handle, 0)
    $usr = [W.G]::GetGuiResources($p.Handle, 1)
    "{0,-9}: WS {1,5:N1} MB, private {2,5:N1} MB, GDI {3,4}, USER {4,4}, handles {5}" -f `
        $t.mode, ($p.WorkingSet64/1MB), ($p.PrivateMemorySize64/1MB), $gdi, $usr, $p.HandleCount
    Stop-Process -Id $p.Id -Force
    Start-Sleep -Milliseconds 300
}
