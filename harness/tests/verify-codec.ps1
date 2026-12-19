# Verify the existing Veltris address codec + BLAKE3 against (a) the recorded
# BLAKE3 reference digests, (b) the REAL Gate C address, (c) negative cases.
# Read-only. No wallet, no network, no client.
param([Parameter(Mandatory=$true)][string]$LibDir)

$ErrorActionPreference = 'Stop'
. (Join-Path $LibDir 'VeltrisBlake3.ps1')
. (Join-Path $LibDir 'VeltrisAddressCodec.ps1')

$pass = 0; $fail = 0
function T { param([string]$Name,[bool]$Ok,[string]$Got='')
    if ($Ok) { $script:pass++; Write-Host ("  [PASS] " + $Name) }
    else { $script:fail++; Write-Host ("  [FAIL] " + $Name + "   got: " + $Got) } }

Write-Host '=== 1. BLAKE3 against the recorded reference digests ==='
# message of length n is the bytes (i % 251)
$ref = @{
    0    = 'af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262'
    1    = '2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213'
    24   = '0b3ab94011d18786d51ed60c6b3fa6ce1b10b14d66d594836b2cc38451f7a8d6'
    61   = '86a2cf17ce886a3be084862ae3c2aacf64f50e88b7334e675afb34365cb9a5bf'
    62   = '1f5ebf4b2abea4e78c2ab709d5ab298e13f494f9237f6dd19c8b90b3b7c83a13'
    63   = 'e9bc37a594daad83be9470df7f7b3798297c3d834ce80ba85d6e207627b7db7b'
    64   = '4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98'
    65   = 'de1e5fa0be70df6d2be8fffd0e99ceaa8eb6e8c93a63f2d8d1c30ecb6b263dee'
    100  = '8e2eb1bba3040b8f611a1240a0e111c74b45cfc9caed10b95f6372db1c40b8b5'
    1024 = '42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7'
    1025 = 'd00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444'
}
# This implementation deliberately covers ONE 64-byte block and REFUSES more,
# throwing rather than returning a wrong digest. An address checksum preimage is
# tag(24) + hrp(4..5) + version(1) + pkh(32) = 61..62 bytes, so one block is
# exactly enough -- and anything over 64 must refuse, which is itself the
# contract being tested.
foreach ($n in ($ref.Keys | Sort-Object)) {
    $msg = New-Object byte[] $n
    for ($i = 0; $i -lt $n; $i++) { $msg[$i] = [byte]($i % 251) }
    $got = ''
    $threw = $false
    try { $got = (Get-VeltrisBlake3Hex -Message $msg).ToLowerInvariant() }
    catch { $threw = $true; $got = 'refused' }
    if ($n -le 64) {
        T ("blake3 len=$n matches the reference") ((-not $threw) -and ($got -ceq $ref[$n])) $got
    } else {
        T ("blake3 len=$n is REFUSED, not answered wrongly") $threw $got
    }
}
Write-Host ''
Write-Host '    the address checksum preimage sizes, which is what must work:'
foreach ($hrp in @('vltr', 'tvltr', 'pvltr', 'dvltr')) {
    $len = 24 + $hrp.Length + 1 + 32
    T ("preimage for hrp '$hrp' is $len bytes, within one block") ($len -le 64) ([string]$len)
}

Write-Host ''
Write-Host '=== 2. the REAL Gate C address (a production positive vector) ==='
$real = 'pvltr1qqsptya7u2eq8fjcudwgwxgsrfydwryp7zn5r37ym728720q699u0fhdtq7q'
$v = Test-VeltrisAddress -Address $real
T 'the real Gate C address is ACCEPTED' ([bool]$v.Accepted) ([string]$v.Reason + ' / ' + [string]$v.Detail)
T 'it is identified as public-testnet' ([string]$v.Network -eq 'public-testnet') ([string]$v.Network)
$v2 = Test-VeltrisAddress -Address $real -RequireNetwork 'public-testnet'
T 'accepted when public-testnet is REQUIRED' ([bool]$v2.Accepted) ([string]$v2.Reason)
$v3 = Test-VeltrisAddress -Address $real -RequireNetwork 'mainnet'
T 'REFUSED when mainnet is required' (-not [bool]$v3.Accepted) ([string]$v3.Reason)

Write-Host ''
Write-Host '=== 3. negative cases -- each must be refused ==='
$neg = @(
    @{ n='empty';                a='' }
    @{ n='uppercase anywhere';   a=$real.Substring(0,10).ToUpperInvariant()+$real.Substring(10) }
    @{ n='one char flipped';     a=($real.Substring(0,$real.Length-1) + $(if($real[-1] -eq 'q'){'p'}else{'q'})) }
    @{ n='truncated by 1';       a=$real.Substring(0,$real.Length-1) }
    @{ n='extra char';           a=$real + 'q' }
    @{ n='wrong hrp vltr';       a=('vltr1' + $real.Substring(6)) }
    @{ n='wrong hrp tvltr';      a=('tvltr1' + $real.Substring(6)) }
    @{ n='bad alphabet char b';  a=($real.Substring(0,$real.Length-1) + 'b') }
    @{ n='no separator';         a=($real -replace '1','q') }
    @{ n='hrp only';             a='pvltr1' }
)
foreach ($c in $neg) {
    $r = Test-VeltrisAddress -Address ([string]$c.a)
    T ("refused: " + $c.n) (-not [bool]$r.Accepted) ('ACCEPTED (reason=' + [string]$r.Reason + ')')
}

Write-Host ''
Write-Host '=== 4. the prefix is bound into the checksum (cross-network forgery) ==='
# Re-label the real address to another network: the data part is unchanged, so
# only a prefix-bound checksum can catch this.
$relabel = 'dvltr1' + $real.Substring(6)
$r = Test-VeltrisAddress -Address $relabel
T 'a re-labelled prefix fails the checksum' (-not [bool]$r.Accepted) ([string]$r.Reason)

Write-Host ''
Write-Host ("TOTAL  pass={0}  fail={1}" -f $pass, $fail)
if ($fail -gt 0) { exit 1 }
exit 0
