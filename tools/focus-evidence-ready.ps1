#requires -Version 7.0
param([Parameter(Mandatory)][string]$Root,[Parameter(Mandatory)][string]$OwnerSession,[Parameter(Mandatory)][string]$RoundId,[Parameter(Mandatory)][string]$ScopeSha256,[Parameter(Mandatory)][string]$CandidateSha256,[Parameter(Mandatory)][string]$ReadinessSource)
$ErrorActionPreference='Stop'
Import-Module (Join-Path $PSScriptRoot 'focus-evidence-monitor.psm1') -Force
New-FocusEvidenceReady -Root $Root -Expected @{owner_session=$OwnerSession;round_id=$RoundId;scope_sha256=$ScopeSha256;candidate_sha256=$CandidateSha256} -Source $ReadinessSource
