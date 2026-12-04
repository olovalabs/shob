param(
    [Parameter(Mandatory)]
    [string]$Path
)

$ErrorActionPreference = 'Stop'
$signature = Get-AuthenticodeSignature -LiteralPath $Path
if ($signature.Status -ne 'Valid' -or -not $signature.TimeStamperCertificate) {
    throw "Expected a valid timestamped Authenticode signature on ${Path}: $($signature.StatusMessage)"
}

$publisher = $signature.SignerCertificate.GetNameInfo('SimpleName', $false)
if ($publisher -ne 'SignPath Foundation') {
    throw "Unexpected publisher on ${Path}: $publisher"
}
