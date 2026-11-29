$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'SETUP_PARSE_FAILED'}
$nodes=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Get-ExistingSecureMcpStateDirectory'},$true))
if($nodes.Count -ne 1){throw 'ROOT_RESOLVER_UNPROVEN'}
. ([scriptblock]::Create($nodes[0].Extent.Text))
$root=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-native-root-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($root)
$checks=0
try{
    foreach($name in @('explicit','codex-legacy','home-codex-legacy','home-legacy','xdg','home-default','userprofile-default','relative','missing-explicit','unavailable')){
        $caseRoot=Join-Path $root $name;[void][IO.Directory]::CreateDirectory($caseRoot)
        $envMap=@{};$expected=$null
        switch -CaseSensitive($name){
            'explicit' {$expected=Join-Path $caseRoot 'explicit';$envMap.TUNNEL_CLIENT_STATE_DIR=$expected;$envMap.CODEX_HOME=Join-Path $caseRoot 'codex'}
            'codex-legacy' {$envMap.CODEX_HOME=Join-Path $caseRoot 'codex';$envMap.HOME=Join-Path $caseRoot 'home';$expected=Join-Path $envMap.CODEX_HOME 'tunnel-mcp'}
            'home-codex-legacy' {$envMap.HOME=Join-Path $caseRoot 'home';$envMap.XDG_STATE_HOME=Join-Path $caseRoot 'xdg';$expected=Join-Path $envMap.HOME '.codex\tunnel-mcp'}
            'home-legacy' {$envMap.HOME=Join-Path $caseRoot 'home';$expected=Join-Path $envMap.HOME '.tunnel-client'}
            'xdg' {$envMap.HOME=Join-Path $caseRoot 'home';$envMap.XDG_STATE_HOME=Join-Path $caseRoot 'xdg';$expected=Join-Path $envMap.XDG_STATE_HOME 'tunnel-client'}
            'home-default' {$envMap.HOME=Join-Path $caseRoot 'home';$expected=Join-Path $envMap.HOME '.local\state\tunnel-client'}
            'userprofile-default' {$envMap.USERPROFILE=Join-Path $caseRoot 'user';$expected=Join-Path $envMap.USERPROFILE '.local\state\tunnel-client'}
            'relative' {$envMap.TUNNEL_CLIENT_STATE_DIR='relative-native-state'}
            'missing-explicit' {$envMap.TUNNEL_CLIENT_STATE_DIR=Join-Path $caseRoot 'absent'}
        }
        if($null -ne $expected){[void][IO.Directory]::CreateDirectory($expected)}
        $countBefore=@(Get-ChildItem -LiteralPath $caseRoot -Force -Recurse).Count
        $mapBefore=$envMap|ConvertTo-Json -Compress
        if($null -ne $expected){
            $observed=Get-ExistingSecureMcpStateDirectory -NativeEnvironment $envMap
            if($observed -cne [IO.Path]::GetFullPath($expected)){throw ('NATIVE_ROOT_ORDER_WRONG '+$name)}
        }else{
            try{$null=Get-ExistingSecureMcpStateDirectory -NativeEnvironment $envMap;throw 'MISSING_ROOT_ACCEPTED'}catch{
                if($_.Exception.GetBaseException().Message -cne 'SECURE_MCP_RECONNECT_NATIVE_STATE_UNAVAILABLE'){throw}
            }
        }
        if(($envMap|ConvertTo-Json -Compress) -cne $mapBefore -or @(Get-ChildItem -LiteralPath $caseRoot -Force -Recurse).Count -ne $countBefore){throw 'ROOT_RESOLUTION_MUTATED_STATE'}
        $checks++
    }
}finally{
    $full=[IO.Path]::GetFullPath($root)
    if(!$full.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -or (Get-Item -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'FIXTURE_DELETE_SCOPE_UNPROVEN'}
    Remove-Item -LiteralPath $full -Recurse -Force
}
[ordered]@{state='PASS';checks=$checks;actualOperatorMetadataReads=0;nativeCommands=0;rootResolutionCreatesNothing=$true;relativeRootRefused=$true;fixtureRemoved=!(Test-Path -LiteralPath $root)}|ConvertTo-Json -Compress
