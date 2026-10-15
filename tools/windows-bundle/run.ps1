# Gói thử Windows của cpfs (D30, D41). Chạy bằng user thường, không cần quyền admin.
# Chỉ ghi trong %TEMP% (cpfs-spike, cpfs-oracle-*, cpfs-8dot3-*) với dữ liệu giả, và tự xóa khi xong.
# Kết quả nằm trong file ket-qua-<giờ>.zip cạnh script này, kể cả khi có bước lỗi.
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$out = Join-Path $here "ket-qua-$stamp"
New-Item -ItemType Directory -Force -Path $out | Out-Null
Start-Transcript -LiteralPath (Join-Path $out 'transcript.txt') | Out-Null

function Step($text) { Write-Host ''; Write-Host "== $text" -ForegroundColor Cyan }
function Note($file, $text) { $text | Out-File -Append -Encoding utf8 -LiteralPath (Join-Path $out $file) }
# Windows PowerShell 5.1 turns a native command's redirected stderr into a terminating error under
# 'Stop'; the info commands run under 'Continue' and their output is kept as text.
function Native([scriptblock]$command) {
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { (& $command 2>&1 | Out-String).Trim() } finally { $ErrorActionPreference = $saved }
}

try {
    Unblock-File -LiteralPath (Join-Path $here 'windows-probe.exe') -ErrorAction Continue
    Unblock-File -LiteralPath (Join-Path $here 'fs-oracle.exe') -ErrorAction Continue

    Step 'Thông tin máy (không có tên file)'
    $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Continue
    Note 'may.txt' "os=$($os.Caption) version=$($os.Version) build=$($os.BuildNumber)"
    $drive = [IO.DriveInfo]::new($env:TEMP.Substring(0, 1))
    Note 'may.txt' "temp-drive-format=$($drive.DriveFormat)"
    Note 'may.txt' "temp-case-sensitive=$(Native { fsutil file queryCaseSensitiveInfo $env:TEMP })"
    # Có sinh tên 8.3 trong %TEMP% không: nếu không, fs-oracle không thể thấy lỗi alias tên ngắn.
    $probe = Join-Path $env:TEMP "cpfs-8dot3-$stamp"
    New-Item -ItemType Directory -Path $probe | Out-Null
    New-Item -ItemType File -Path (Join-Path $probe 'abcdefghij.txt') | Out-Null
    $listing = Native { cmd /c dir /x "$probe" }
    Note 'may.txt' "short-names=$($listing -match 'ABCDEF~1\.TXT')"
    Remove-Item -LiteralPath $probe -Recurse -Force

    Step 'windows-probe: thùng rác, path dài, file đang mở, tên đặc biệt (W1-W9)'
    Write-Host 'Nếu Windows hỏi có XÓA VĨNH VIỄN file nào không, hãy chọn NO.'
    $probeReport = Join-Path $env:TEMP 'cpfs-spike-report.txt'
    Remove-Item -LiteralPath $probeReport -ErrorAction SilentlyContinue
    '' | & (Join-Path $here 'windows-probe.exe') | Out-Host
    Note 'exit.txt' "windows-probe exit=$LASTEXITCODE"
    if (Test-Path -LiteralPath $probeReport) {
        Copy-Item -LiteralPath $probeReport (Join-Path $out 'windows-probe.txt')
    } else {
        Note 'exit.txt' 'windows-probe: no report'
    }

    $runs = @(
        @{ Mode = 'families'; Verbatim = $false },
        @{ Mode = 'families'; Verbatim = $true },
        @{ Mode = 'sweep'; Verbatim = $false },
        @{ Mode = 'sweep'; Verbatim = $true }
    )
    foreach ($run in $runs) {
        $tag = if ($run.Verbatim) { 'verbatim' } else { 'plain' }
        Step "fs-oracle $($run.Mode) $tag (sweep mất vài phút)"
        $dir = Join-Path $env:TEMP "cpfs-oracle-$($run.Mode)-$tag-$stamp"
        $argv = @('--mode', $run.Mode, '--target', 'windows', '--dir', $dir,
            '--out', (Join-Path $out "oracle-$($run.Mode)-$tag.txt"))
        if ($run.Verbatim) { $argv += '--verbatim' }
        $watch = [Diagnostics.Stopwatch]::StartNew()
        & (Join-Path $here 'fs-oracle.exe') @argv
        Note 'exit.txt' "oracle $($run.Mode) $tag exit=$LASTEXITCODE seconds=$([int]$watch.Elapsed.TotalSeconds)"
    }
} catch {
    Write-Host "Lỗi: $_" -ForegroundColor Red
    Note 'exit.txt' "script error: $_"
} finally {
    Stop-Transcript | Out-Null
    $zip = "$out.zip"
    Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip -Force
    Step 'Xong'
    Write-Host "Gửi lại file này cho agent: $zip"
    Read-Host 'Nhấn Enter để đóng'
}
