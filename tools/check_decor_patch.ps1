#!/usr/bin/env pwsh
<#
.SYNOPSIS
  校验 compositor/aqua-decor.patch 的补丁清单，并在 niri 源码上试打。

.DESCRIPTION
  只做只读检查：哈希 / 字节数 / 文件数 / 增删行，以及 `git apply --check`。
  不修改 niri 源码。给 CI、交接和“改完补丁忘了更新清单”用。

.PARAMETER NiriRoot
  niri 源码目录；不存在时跳过 apply 检查，只校验补丁本身。

.PARAMETER Json
  输出一行 JSON，方便脚本消费。
#>
[CmdletBinding()]
param(
    [string]$NiriRoot = "",
    [switch]$Json
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
if (-not $NiriRoot) {
    $NiriRoot = Join-Path (Split-Path -Parent $root) "niri-main"
}
$manifestPath = Join-Path $root "compositor/patch-manifest.json"
if (-not (Test-Path -LiteralPath $manifestPath)) {
    [Console]::Error.WriteLine("缺少清单：$manifestPath")
    exit 1
}

$manifest = Get-Content -Raw -LiteralPath $manifestPath | ConvertFrom-Json
$patchPath = Join-Path $root $manifest.patch
if (-not (Test-Path -LiteralPath $patchPath)) {
    [Console]::Error.WriteLine("缺少补丁：$patchPath")
    exit 1
}

$problems = [System.Collections.Generic.List[string]]::new()
$hash = (Get-FileHash -LiteralPath $patchPath -Algorithm SHA256).Hash.ToLowerInvariant()
$bytes = (Get-Item -LiteralPath $patchPath).Length
$files = 0
$insertions = 0
$deletions = 0
$apply = "skipped"

if ($hash -ne $manifest.sha256.ToString().ToLowerInvariant()) {
    $problems.Add("sha256 不一致：实际 $hash，清单 $($manifest.sha256)")
}
if ($bytes -ne [int]$manifest.bytes) {
    $problems.Add("字节数不一致：实际 $bytes，清单 $($manifest.bytes)")
}

if (Test-Path -LiteralPath $NiriRoot) {
    Push-Location $NiriRoot
    try {
        $check = & git apply --check $patchPath 2>&1
        if ($LASTEXITCODE -ne 0) {
            $problems.Add("git apply --check 失败：$($check -join ' ')")
        } else {
            $apply = "ok"
        }

        $numstat = & git apply --numstat $patchPath 2>$null
        if ($LASTEXITCODE -eq 0) {
            foreach ($line in $numstat) {
                $parts = $line -split "`t"
                if ($parts.Count -lt 3) { continue }
                $files++
                if ($parts[0] -match '^\d+$') { $insertions += [int]$parts[0] }
                if ($parts[1] -match '^\d+$') { $deletions += [int]$parts[1] }
            }
            if ($files -ne [int]$manifest.files) {
                $problems.Add("文件数不一致：实际 $files，清单 $($manifest.files)")
            }
            if ($insertions -ne [int]$manifest.insertions) {
                $problems.Add("新增行不一致：实际 $insertions，清单 $($manifest.insertions)")
            }
            if ($deletions -ne [int]$manifest.deletions) {
                $problems.Add("删除行不一致：实际 $deletions，清单 $($manifest.deletions)")
            }
        } else {
            $problems.Add("git apply --numstat 失败")
        }
    } finally {
        Pop-Location
    }
} else {
    $problems.Add("niri 源码目录不存在：$NiriRoot（跳过 apply 检查）")
}

$result = [ordered]@{
    ok = ($problems.Count -eq 0)
    patch = $manifest.patch
    sha256 = $hash
    bytes = $bytes
    files = $files
    insertions = $insertions
    deletions = $deletions
    apply = $apply
    problems = @($problems)
}

if ($Json) {
    $result | ConvertTo-Json -Compress
} elseif ($problems.Count -eq 0) {
    Write-Output "patch=$($result.patch) bytes=$bytes sha256=$hash files=$files +$insertions -$deletions apply=$apply"
} else {
    [Console]::Error.WriteLine(($problems -join "`n"))
    exit 1
}
