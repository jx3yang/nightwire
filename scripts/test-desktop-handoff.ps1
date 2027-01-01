# Test only. Launch certified binaries on a disposable profile and loopback port.
# Fake Codex and Claude processes never contact an account. No desktop/Discord installation.
param([ValidateSet('full-host','workspace')][string]$Mode='full-host')
$ErrorActionPreference='Stop'
& (Join-Path $PSScriptRoot 'test-desktop-launch.ps1')
& (Join-Path $PSScriptRoot 'test-retire-desktop.ps1')
& (Join-Path $PSScriptRoot 'test-unified-selection.ps1')
Add-Type -AssemblyName System.Security
$source=Split-Path -Parent $PSScriptRoot
$bin=Join-Path $source 'native\target\nightwire-ready'
$tmp=Join-Path ([IO.Path]::GetTempPath()) ("nightwire-swap-"+[Guid]::NewGuid().ToString('N'))
$mesh=Join-Path $tmp 'Nightwire\mesh'
$runtime=Join-Path $mesh 'runtime'
$null=New-Item -ItemType Directory -Path $mesh -Force
$fake=Join-Path $tmp 'codex.exe'
$code=@'
using System;
using System.IO;
using System.Web.Script.Serialization;
class Fake {
    static JavaScriptSerializer json=new JavaScriptSerializer();
    static dynamic Read() { return json.Deserialize<dynamic>(Console.ReadLine()); }
    static void Send(object o) { Console.WriteLine(json.Serialize(o)); }
    static dynamic Agent(string args,string input) {
        var path=Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"nightwire.exe");
        var options=new System.Diagnostics.ProcessStartInfo(path,"agent "+args);
        options.UseShellExecute=false;
        options.CreateNoWindow=true;
        options.RedirectStandardOutput=true;
        options.RedirectStandardInput=true;
        using(var child=System.Diagnostics.Process.Start(options)){
            if(input!=null) child.StandardInput.WriteLine(input);
            child.StandardInput.Close();
            var body=child.StandardOutput.ReadToEnd();
            child.WaitForExit();
            if(child.ExitCode!=0) throw new Exception("Agent CLI failed");
            return json.Deserialize<dynamic>(body);
        }
    }
    static void Claude(string sid) {
        var tmp=Environment.GetEnvironmentVariable("LOCALAPPDATA");
        var args=Environment.GetCommandLineArgs();
        var permissions=Array.IndexOf(args,"--permission-mode");
        bool full=File.Exists(Path.Combine(tmp,"expect-full-host"));
        if(permissions<0 || args[permissions+1]!=(full?"bypassPermissions":"acceptEdits"))return;
        foreach(string flag in new[]{"--restricted","--disable-slash-commands","--disallowedTools","--tools"}){
            if((Array.IndexOf(args,flag)>=0)==full)return;
        }
        int resume=Array.IndexOf(args,"--resume");
        if(resume>=0)sid=args[resume+1];
        var file=Path.Combine(tmp,@".claude\projects\sample",sid+".jsonl");
        var cwd=Directory.GetCurrentDirectory();
        var start=Read();
        if(File.Exists(file)!=(resume>=0))return;
        File.AppendAllText(file,json.Serialize(new{type="user",sessionId=sid,cwd=cwd,isSidechain=false,
            timestamp=DateTime.UtcNow.ToString("o"),message=(object)start["message"]})+"\n");
        Send(new{type="system",subtype="init",session_id=sid});
        if(resume>=0){
            Send(new{type="result",subtype="success",session_id=sid,result="resumed-claude"});
            return;
        }
        string[] inputs=new string[3];
        string[] ids=new string[3];
        for(int i=0;i<inputs.Length;i++){
            var msg=Read();
            var stamp=DateTime.UtcNow.ToString("o");
            string id=msg["uuid"];
            ids[i]=id;
            File.AppendAllText(file,json.Serialize(new{type="queue-operation",operation="enqueue",
                sessionId=sid,timestamp=stamp})+"\n");
            Send(new{type="command_lifecycle",session_id=sid,state="queued",command_uuid=id});
            inputs[i]=json.Serialize(new{type="attachment",uuid=Guid.NewGuid().ToString(),
                sessionId=sid,cwd=cwd,isSidechain=false,timestamp=stamp,
                attachment=new{type="queued_command",commandMode="prompt",rowSource="local",
                    source_uuid=id,prompt=(object)msg["message"]["content"]}});
        }
        // The transcript deliberately lags both the writes and the API swap.
        File.WriteAllText(Path.Combine(tmp,"claude-queued"),"ready");
        var until=DateTime.UtcNow.AddSeconds(60);
        while(!File.Exists(Path.Combine(tmp,"claude-drain"))){
            if(DateTime.UtcNow>=until)return;
            System.Threading.Thread.Sleep(30);
        }
        for(int i=0;i<inputs.Length;i++){
            File.AppendAllText(file,inputs[i]+"\n"+json.Serialize(new{type="queue-operation",
                operation="remove",sessionId=sid,content="private bookkeeping"})+"\n");
            Send(new{type="user",uuid=ids[i],session_id=sid});
        }
        Send(new{type="result",subtype="success",session_id=sid,result="done-claude"});
    }
    static void Main() {
        string sid=Guid.NewGuid().ToString();
        if(Path.GetFileNameWithoutExtension(Environment.GetCommandLineArgs()[0])=="claude"){
            Claude(sid);
            return;
        }
        if(Read()["method"]!="initialize") return;
        Send(new{id=1,result=new{}});
        Read();
        var thread=Read();
        if(thread["method"]=="account/rateLimits/read"){
            File.AppendAllText(Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"lookups.txt"),"1");
            Send(new{id=2,result=new{rateLimits=new{limitId="codex",primary=new{windowDurationMins=300,usedPercent=24}},testPrivateField="excluded"}});
            return;
        }
        if(thread["method"]=="thread/resume") sid=thread["params"]["threadId"];
        bool full=File.Exists(Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"expect-full-host"));
        string access=full?"dangerFullAccess":"workspaceWrite";
        if(thread["params"]["sandbox"]!=(full?"danger-full-access":"workspace-write"))return;
        Send(new{id=2,result=new{thread=new{id=sid},cwd=Directory.GetCurrentDirectory(),approvalPolicy="never",sandbox=new{type=access,networkAccess=full}}});
        var start=Read();
        if(start["method"]!="turn/start" || start["params"]["sandboxPolicy"]["type"]!=access) return;
        Send(new{id=3,result=new{turn=new{id="turn"}}});
        int pid=System.Diagnostics.Process.GetCurrentProcess().Id;
        Send(new{method="item/completed",@params=new{threadId=sid,turnId="turn",item=new{type="agentMessage",text="working-"+pid,phase="commentary"}}});
        if (start["params"]["input"][0]["text"]=="start"){
            Send(new{id="q",method="item/tool/requestUserInput",@params=new{threadId=sid,turnId="turn",questions=new[]{new{id="field",question="Which?"}}}});
            if (Read()["result"]["answers"]["field"]["answers"][0]!="blue") return;
        }
        string first=start["params"]["input"][0]["text"];
        if(first=="suggestions"){
            // Same public shape in the Codex rollout and on app-server stdout.
            var source=Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),@".codex\sessions\2026\01\01");
            Directory.CreateDirectory(source);
            var file=Path.Combine(source,"rollout-test-"+sid+".jsonl");
            string body="Format?\n- HTML\n- CSV";
            var choices=new[]{new{title="Format?",options=new[]{"HTML","CSV"},privateField="excluded"}};
            var item=new{type="AgentMessage",phase="final_answer",delivery="async",content=new[]{new{type="Text",text=body}},questions=choices};
            File.WriteAllLines(file,new[]{
                json.Serialize(new{type="session_meta",payload=new{id=sid,cwd=Directory.GetCurrentDirectory()}}),
                json.Serialize(new{type="event_msg",payload=new{type="token_count",info=new{last_token_usage=new{total_tokens=10000},model_context_window=50000,auto_compact_token_limit=45000}}}),
                json.Serialize(new{type="event_msg",payload=new{thread_id=sid,type="item_completed",item=item}})
            });
            Send(new{method="item/completed",@params=new{threadId=sid,turnId="turn",item=new{type="agentMessage",text=body,phase="final_answer",delivery="async",questions=choices}}});
        }
        if(first.StartsWith("contact ")){
            string destination=first.Substring(8);
            var roster=Agent("list",null);
            string key=Guid.NewGuid().ToString("N");
            string cmd="send "+destination+" "+key;
            var sent=Agent(cmd,"from another agent");
            var retry=Agent(cmd,"from another agent");
            if(sent["status"]!="steering" || retry["duplicate"]!=true)return;
            Send(new{method="item/completed",@params=new{threadId=sid,turnId="turn",item=new{type="agentMessage",text="done-"+roster["self"],phase="final_answer"}}});
            Send(new{method="turn/completed",@params=new{threadId=sid,turn=new{id="turn",status="completed"}}});
            return;
        }
        var steer=Read();
        if(steer["method"]!="turn/steer" || steer["params"]["expectedTurnId"]!="turn") return;
        Send(new{id=steer["id"],result=new{turnId="turn"}});
        Send(new{method="item/started",@params=new{threadId=sid,turnId="turn",item=new{type="userMessage",clientId=steer["params"]["clientUserMessageId"]}}});
        Send(new{method="item/completed",@params=new{threadId=sid,turnId="turn",item=new{type="agentMessage",text="done-"+pid+"-"+steer["params"]["input"][0]["text"],phase="final_answer"}}});
        Send(new{method="turn/completed",@params=new{threadId=sid,turn=new{id="turn",status="completed"}}});
    }
}
'@
Add-Type -TypeDefinition $code -OutputAssembly $fake -OutputType ConsoleApplication -ReferencedAssemblies System.Web.Extensions,Microsoft.CSharp,System.Core
if (!(Test-Path -LiteralPath $fake)){throw 'Missing test CLI'}
Copy-Item -LiteralPath $fake -Destination (Join-Path $tmp 'claude.exe')
$listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start()
$address=$listener.LocalEndpoint.ToString()
$listener.Stop()
function New-RequestId { [Guid]::NewGuid().ToString('N') }
$key=(New-RequestId)+(New-RequestId)
[IO.File]::WriteAllBytes((Join-Path $mesh 'host.key'),[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::ASCII.GetBytes($key),$null,'CurrentUser'))
function Invoke-DesktopApi($body) {
    Invoke-RestMethod -Method Post -Uri "http://$address/v1" -ContentType 'application/json' -Headers @{Authorization="Bearer $key"} -Body ($body | ConvertTo-Json -Compress -Depth 9) -TimeoutSec 10
}
function Wait-Online($receipt){
    $until=[DateTime]::UtcNow.AddSeconds(35)
    do {
        if ($process.HasExited) {throw 'Isolated supervisor exited'}
        Start-Sleep -Milliseconds 200
        $file=Join-Path $runtime 'state.json'
        if(Test-Path -LiteralPath $file){
            $s=Get-Content -LiteralPath $file -Raw|ConvertFrom-Json
            if($s.receipt -eq $receipt -and $s.phase -eq 'online'){return $s.current}
        }
    }while([DateTime]::UtcNow -lt $until)
    throw "No readiness receipt. Last phase $($s.phase)"
}
function Switch-Api($action){
    $nonce=New-RequestId
    $file=Join-Path $runtime 'swap.tmp'
    [IO.File]::WriteAllText($file,(@{action=$action;nonce=$nonce}|ConvertTo-Json -Compress))
    [IO.File]::Move($file,(Join-Path $runtime 'request.json'))
    Wait-Online $nonce
}
function Wait-Answer($id,$prefix){
    for($i=0;$i -lt 75;$i++){
        $page=Invoke-DesktopApi @{op='read';id=$id}
        if ($page.answer -like "$prefix-*"){return $page}
        if ($page.state -ne 'Running'){break}
        Start-Sleep -Milliseconds 150
    }
    throw "Fixture did not produce $prefix. State $($page.state)"
}
# Seed a pre-existing terminal transcript. An appended tool call should
# stay quiet, while a new visible reply should become unread on this host.
$sid=[Guid]::NewGuid().ToString()
$project=New-Item -ItemType Directory -Path (Join-Path $tmp '.claude\projects\sample') -Force
$log=Join-Path $project.FullName "$sid.jsonl"
function Add-TestMessage($role,$content){
    $row=@{type=$role;sessionId=$sid;isSidechain=$false;cwd=$tmp;timestamp=[DateTime]::UtcNow.ToString('o');message=@{role=$role;content=$content}}
    if ($role -eq 'assistant' -and $content -is [string]) {
        $row.message.model='test-model'
        $row.message.usage=@{input_tokens=2000;cache_read_input_tokens=16000;cache_creation_input_tokens=2000;output_tokens=700;context_window_size=200000;auto_compact_token_limit=160000}
    }
    [IO.File]::AppendAllText($log,($row|ConvertTo-Json -Depth 8 -Compress)+"`n")
}
Add-TestMessage 'user' 'from the terminal'
Add-TestMessage 'assistant' 'before startup'
$first=New-RequestId
$flag='workspace'
if($Mode -eq 'full-host'){
    $flag='--full-host'
    [IO.File]::WriteAllText((Join-Path $tmp 'expect-full-host'),'yes')
}
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $bin 'nightwire-supervisor.exe'),('--desktop "'+$source+'" '+$flag+' '+$address+' '+$first))
$start.WorkingDirectory=$tmp
$start.UseShellExecute=$false
$start.CreateNoWindow=$true
foreach($name in 'LOCALAPPDATA','APPDATA','USERPROFILE','HOME','TEMP','TMP'){$start.EnvironmentVariables[$name]=$tmp}
$start.EnvironmentVariables['PATH']=$tmp+';'+$env:WINDIR+'\System32'
$process=[Diagnostics.Process]::Start($start)
try{
    $old=Wait-Online $first
    Copy-Item -LiteralPath (Join-Path $bin 'nightwire.exe') -Destination (Join-Path $tmp 'nightwire.exe')
    $catalog=Invoke-DesktopApi @{op='list'}
    $expectedAccess=if($Mode -eq 'full-host'){'full'}else{'workspace'}
    if($catalog.desktop_access -ne $expectedAccess){throw 'Incorrect desktop access on the host'}
    if(!$catalog.independent -or $catalog.release -ne $old){throw 'Wrong host'}
    if($catalog.home -ne 1){throw 'Missing Home support'}
    $snapDir=New-Item -ItemType Directory -Path (Join-Path $tmp 'RealityMarble') -Force
    $reset=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()+7200
    $snap=@{rate_limits=@{five_hour=@{used_percentage=31;resets_at=$reset}};private='excluded'}
    [IO.File]::WriteAllText((Join-Path $snapDir.FullName 'claude-limits.json'),($snap | ConvertTo-Json -Compress -Depth 6))
    $overview=Invoke-DesktopApi @{op='home'}
    for($i=0;$i -lt 30 -and ($overview.codex.loading -or $null -eq $overview.system.rust_cpu);$i++){
        Start-Sleep -Milliseconds 150
        $overview=Invoke-DesktopApi @{op='home'}
    }
    if ($overview.codex.windows[0].remaining -ne 76 -or $overview.claude.windows[0].remaining -ne 69 -or
        $overview.system.rust_rss -le 0 -or $null -eq $overview.system.rust_cpu -or
        $overview.system.host_total -le 0 -or ($overview | ConvertTo-Json -Depth 8) -match 'excluded' -or
        [IO.File]::ReadAllText((Join-Path $tmp 'lookups.txt')) -ne '1') {throw 'Home quota, resource, filtering or caching check failed'}
    $external=$catalog.sessions | Where-Object agent -eq 'claude' | Where-Object external
    if (!$external.id -or $external.unread){throw 'Missing or unexpectedly unread terminal history'}
    Add-TestMessage 'assistant' @(@{type='tool_use';name='Read'})
    $tool=(Invoke-DesktopApi @{op='list'}).sessions | Where-Object id -eq $external.id
    if (!$tool -or $tool.unread -or $tool.activity_ms -ne $external.activity_ms){throw 'Tool call changed the inbox'}
    Add-TestMessage 'assistant' 'after startup'
    $catalog=Invoke-DesktopApi @{op='list'}
    $reply=$catalog.sessions | Where-Object id -eq $external.id
    if (!$reply.unread -or $reply.activity_ms -le $external.activity_ms){throw 'Terminal reply missing from inbox'}
    $terminalPage=Invoke-DesktopApi @{op='read';id=$external.id;timeline=$true}
    if ($terminalPage.unread_version -ne $reply.version -or $terminalPage.messages[-1].text -ne 'after startup'){throw 'Unread reply does not match terminal history'}
    if ($terminalPage.context.used -ne 20000 -or $terminalPage.context.percent -ne 10 -or
        $terminalPage.context.window -ne 200000 -or $terminalPage.context.compact_at -ne 160000 -or
        $terminalPage.context.compact_source -ne 'reported') {throw 'Incorrect terminal context or compaction reading'}
    $initialEvents=Invoke-DesktopApi @{op='events';after=$catalog.cursor}
    if (!($initialEvents.events | Where-Object { $_.id -eq $external.id -and $_.kind -eq 'inbox' })) {throw 'Missing terminal inbox notification'}
    $unpaired=[Net.WebSockets.ClientWebSocket]::new()
    try {
        $rejected=$false
        try {
            $unpaired.ConnectAsync("ws://$address/v1/events?after=0",[Threading.CancellationToken]::None).GetAwaiter().GetResult() | Out-Null
        } catch { $rejected=$true }
        if(!$rejected){throw 'WebSocket accepted an unpaired client'}
    } finally { $unpaired.Dispose() }
    $ws=[Net.WebSockets.ClientWebSocket]::new()
    $ws.Options.SetRequestHeader('Authorization',"Bearer $key")
    $ws.ConnectAsync("ws://$address/v1/events?after=$($initialEvents.cursor)",[Threading.CancellationToken]::None).GetAwaiter().GetResult() | Out-Null
    $a=Invoke-DesktopApi @{op='send';id='new:codex';prompt='start';request_id=(New-RequestId)}
    $buffer=New-Object byte[] 8192
    $deadline=[Threading.CancellationTokenSource]::new(5000)
    $packet=$ws.ReceiveAsync([ArraySegment[byte]]::new($buffer),$deadline.Token).GetAwaiter().GetResult()
    $evt=[Text.Encoding]::UTF8.GetString($buffer,0,$packet.Count)|ConvertFrom-Json
    if ($evt.events[0].kind -ne 'started'){throw 'Wrong WebSocket event'}
    $ws.Dispose()
    $before=Wait-Answer $a.id 'working'
    $agentPid=$before.answer.Split('-')[1]
    for($i=0;$i -lt 30 -and !$before.question.key;$i++){
        Start-Sleep -Milliseconds 100
        $before=Invoke-DesktopApi @{op='read';id=$a.id}
    }
    if(!$before.question.key){throw 'Provider question missing'}
    if ((Invoke-DesktopApi @{op='clear';id=$a.id;request_id=(New-RequestId)}).status -ne 'busy') {throw 'Clear accepted on a running session'}
    $clearRequest=@{op='clear';id=$external.id;request_id=(New-RequestId)}
    if ((Invoke-DesktopApi $clearRequest).status -ne 'cleared') {throw 'Failed to clear idle terminal chat'}
    $cleared=Invoke-DesktopApi @{op='read';id=$external.id;timeline=$true}
    if (!$cleared.context.cleared -or $cleared.context.used -ne 0 -or $cleared.messages[0].kind -ne 'clear' -or !$cleared.before) {throw 'Missing clear boundary'}
    $library=@{folders=@{Games=$false};titles=@{};members=@{};order=@{};folder_order=@('','Games')}
    $library.members[$a.id]='Games'
    $saved=Invoke-DesktopApi @{op='organize';revision=0;library=$library}
    if($saved.status -ne 'saved'){throw 'Folder sync failed'}
    # No previous release yet. Rejection must preserve the listener and turn.
    $requestId=New-RequestId
    [IO.File]::WriteAllText((Join-Path $runtime 'reject.tmp'),(@{action='rollback';nonce=$requestId}|ConvertTo-Json -Compress))
    [IO.File]::Move((Join-Path $runtime 'reject.tmp'),(Join-Path $runtime 'request.json'))
    for($i=0;$i -lt 40;$i++){
        Start-Sleep -Milliseconds 100
        $state=Get-Content -LiteralPath (Join-Path $runtime 'state.json') -Raw|ConvertFrom-Json
        if($state.receipt -eq $requestId){break}
    }
    if($state.receipt -ne $requestId -or $state.phase -ne 'rejected' -or $state.current -ne $old){throw 'Bad rollback not rejected'}
    $next=Switch-Api 'update'
    if ($old -eq $next) {throw 'Backend did not change'}
    $newList=Invoke-DesktopApi @{op='list'}
    if($newList.library.members.($a.id) -ne 'Games'){throw 'Folder lost'}
    if ($newList.library.folder_order[1] -ne 'Games'){throw 'Custom folder order lost'}
    if ((Invoke-DesktopApi $clearRequest).status -ne 'duplicate') {throw 'Clear receipt lost on API replacement'}
    $oldHistory=Invoke-DesktopApi @{op='read';id=$external.id;timeline=$true;before=$cleared.before}
    if ($oldHistory.messages[-1].text -ne 'after startup' -or $oldHistory.context) {throw 'Clear lost scrollback or returned stale context'}
    $initial=$newList.sessions | Where-Object id -eq $a.id
    if (!$initial.unread -or !$initial.activity_ms -or $initial.version -ne $before.unread_version){throw 'Unread reply lost on update'}
    $after=Invoke-DesktopApi @{op='read';id=$a.id}
    if (!$after.steer -or $after.steer -ne $before.steer -or $after.answer -ne $before.answer){throw 'Turn lost'}
    if($after.question.key -ne $before.question.key){throw 'Question lost during handoff'}
    $response=Invoke-DesktopApi @{op='answer';id=$a.id;steer=$after.steer;prompt='blue';question=$after.question.key;request_id=(New-RequestId)}
    if($response.status -ne 'answered'){throw 'Answer was not saved'}
    if ($newList.session_folders -ne 1) {throw 'Folder-aware session creation not advertised'}
    $startInFolder=@{op='send';id='new:codex';prompt='other';folder='Games';request_id=(New-RequestId)}
    $b=Invoke-DesktopApi $startInFolder
    if ((Invoke-DesktopApi $startInFolder).status -ne 'duplicate') {throw 'Folder send retry did not deduplicate'}
    $other=Wait-Answer $b.id 'working'
    $runners=@(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)"| Where-Object CommandLine -Match ' runner ')
    if($runners.Count -ne 2 -or !($runners.ExecutablePath -like "*\$old\*") -or !($runners.ExecutablePath -like "*\$next\*")){throw 'Expected two independent releases'}
    $steer=@{op='steer';id=$a.id;steer=$after.steer;prompt='second-client';request_id=(New-RequestId)}
    if ((Invoke-DesktopApi $steer).status -ne 'steering'){throw 'Steering failed'}
    if ((Invoke-DesktopApi $steer).status -ne 'duplicate'){throw 'Duplicate not fenced'}
    $final=Wait-Answer $a.id 'done'
    if ($final.answer -ne "done-$agentPid-second-client" -or $final.followups[0].state -ne 'recorded'){throw 'Provider changed or receipt missing'}
    if ($final.unread_version -le $before.unread_version){throw 'No new reply revision'}
    $stale=Invoke-DesktopApi @{op='seen';id=$a.id;version=$before.unread_version}
    if(!$stale.unread){throw 'Old page marked the new message seen'}
    $seen=Invoke-DesktopApi @{op='seen';id=$a.id;version=$final.unread_version}
    if($seen.unread){throw 'New reply still unread'}
    if ((Switch-Api 'rollback') -ne $old){throw 'Rollback failed'}
    # Simulate an abrupt API crash. Only the disposable profile's exact API child can be stopped.
    $owner=Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)"|Where-Object { $_.ExecutablePath -eq (Join-Path $runtime "releases\$old\nightwire.exe") -and $_.CommandLine -match ' mesh serve( --full-host)?$' }
    if(@($owner).Count -ne 1){throw 'Expected one isolated API'}
    $api=Get-Process -Id $owner.ProcessId
    if($api.Path -ne $owner.ExecutablePath){throw 'Isolated API identity changed'}
    $api.Kill()
    $null=$api.WaitForExit(3000)
    $reconnected=$null
    for($i=0;$i -lt 25;$i++){
        Start-Sleep -Milliseconds 300
        try {$reconnected=Invoke-DesktopApi @{op='read';id=$b.id};break} catch {}
    }
    if ($reconnected.steer -ne $other.steer -or !$reconnected.steer){throw 'Lost turn after crash'}
    $null=Invoke-DesktopApi @{op='list'}
    $fresh=Invoke-DesktopApi @{op='read';id=$external.id;timeline=$true}
    if (!$fresh.context.cleared -or $fresh.before -ne $cleared.before) {throw 'Fresh context lost after rollback and API crash'}
    Write-Host 'PASS. Context, active-turn protection, clear, replay and scrollback survived host replacement, rollback and API crash.'
    $null=Invoke-DesktopApi @{op='steer';id=$b.id;steer=$other.steer;prompt='rollback';request_id=(New-RequestId)}
    $result=Wait-Answer $b.id 'done'
    if ($result.answer -ne "done-$($other.answer.Split('-')[1])-rollback"){throw 'Rollback lost provider'}
    $lastList=Invoke-DesktopApi @{op='list'}
    if ($lastList.library.members.($b.id) -ne 'Games') {throw 'New chat folder lost after rollback or API crash'}
    $oldRow=$lastList.sessions | Where-Object id -eq $a.id
    $newRow=$lastList.sessions | Where-Object id -eq $b.id
    if (!$newRow.unread -or $oldRow.unread -or $newRow.activity_ms -le $oldRow.activity_ms) {throw 'Wrong shared read state or activity order'}
    $changes=Invoke-DesktopApi @{op='events';after=$evt.cursor}
    if (@($changes.events | Where-Object kind -eq 'seen').Count -ne 1) {throw 'Wrong read receipt count'}
    if (@($changes.events | Where-Object kind -eq 'finished').Count -ne 2) {throw 'Lost event'}
    $dest=Invoke-DesktopApi @{op='send';id='new:codex';prompt='recipient';request_id=(New-RequestId)}
    $null=Wait-Answer $dest.id 'working'
    $sender=Invoke-DesktopApi @{op='send';id='new:codex';prompt=('contact '+$dest.id);request_id=(New-RequestId)}
    $sent=Wait-Answer $sender.id 'done'
    $received=Wait-Answer $dest.id 'done'
    if ($sent.answer -ne ('done-'+$sender.id) -or !$received.answer.Contains('from another agent')) {throw 'Wrong agent route'}
    $outbound=@($sent.messages | Where-Object mid -like 'mail:*')
    $inbound=@($received.messages | Where-Object mid -like 'mail:*')
    if ($inbound.Count -ne 1 -or $outbound.Count -ne 1 -or
        $inbound[0].mid -ne $outbound[0].mid -or $inbound[0].sender -ne $outbound[0].sender -or
        $inbound[0].sender -notlike ('*'+$sender.id.Substring(26))) {throw 'Agent message attribution or deduplication failed'}
    Write-Host 'PASS. Two provider processes, real agent CLI, sender identification, live agent steering, retry and both histories verified.'
    $asyncPrompt=Invoke-DesktopApi @{op='send';id='new:codex';prompt='suggestions';request_id=(New-RequestId)}
    for($i=0;$i -lt 60;$i++){
        $pending=Invoke-DesktopApi @{op='read';id=$asyncPrompt.id}
        if($pending.answer -eq "Format?`n- HTML`n- CSV"){break}
        Start-Sleep -Milliseconds 100
    }
    if($pending.answer -ne "Format?`n- HTML`n- CSV"){throw 'Async question was held for the final answer or duplicated'}
    $promptPage=Invoke-DesktopApi @{op='read';id=$asyncPrompt.id;source='provider';timeline=$true}
    if(!$promptPage.steer -or $promptPage.question -or $promptPage.context.percent -ne 20 -or
        $promptPage.context.compact_at -ne 45000 -or $promptPage.messages[-1].questions[0].options[1] -ne 'CSV' -or
        ($promptPage | ConvertTo-Json -Depth 10) -match 'excluded'){throw 'Missing or unsafe async reply choices on the session API'}
    $reply=Invoke-DesktopApi @{op='steer';id=$asyncPrompt.id;steer=$promptPage.steer;prompt=$promptPage.messages[-1].questions[0].options[1];request_id=(New-RequestId)}
    if($reply.status -ne 'steering' -or (Wait-Answer $asyncPrompt.id 'done').answer -notlike 'done-*-CSV'){throw 'Selected reply failed to steer'}
    Write-Host 'PASS. Codex async prompts appeared before completion, retained their choices and accepted a live reply.'
    $testClaude=Invoke-DesktopApi @{op='send';id='new:claude';prompt='repeat';request_id=(New-RequestId)}
    $readClaude=@{op='read';id=$testClaude.id;source='provider';timeline=$true}
    for($i=0;$i -lt 75;$i++){
        $chat=Invoke-DesktopApi $readClaude
        if($chat.source -eq 'provider' -and $chat.steer){break}
        Start-Sleep -Milliseconds 100
    }
    if($chat.source -ne 'provider' -or !$chat.steer){throw 'No Claude test transcript'}
    foreach($text in 'repeat','repeat','third'){
        $msg=@{op='steer';id=$testClaude.id;prompt=$text;steer=$chat.steer;request_id=(New-RequestId)}
        if((Invoke-DesktopApi $msg).status -ne 'steering'){throw 'Claude test steer failed'}
    }
    for($i=0;$i -lt 75;$i++){
        $queued=Invoke-DesktopApi $readClaude
        if((Test-Path -LiteralPath (Join-Path $tmp 'claude-queued')) -and
           @($queued.followups | Where-Object transcript -eq 'pending').Count -eq 3){break}
        Start-Sleep -Milliseconds 100
    }
    $null=Switch-Api 'update'
    $reopened=Invoke-DesktopApi $readClaude
    foreach($p in $queued,$reopened){
        if($p.steer -ne $chat.steer -or $p.messages.Count -ne 1 -or
            ($p.followups.draft.text -join ',') -ne 'third,repeat,repeat' -or
            @($p.followups | Where-Object transcript -eq 'pending').Count -ne 3){
            throw 'Lost or duplicated pending Claude inputs during API handoff'
        }
    }
    [IO.File]::WriteAllText((Join-Path $tmp 'claude-drain'),'go')
    $null=Wait-Answer $testClaude.id 'done'
    $drained=Invoke-DesktopApi $readClaude
    if(($drained.messages.text -join ',') -ne 'repeat,repeat,repeat,third' -or
        @($drained.followups | Where-Object transcript -eq 'visible').Count -ne 3 -or
        @($drained.followups | Where-Object state -eq 'recorded').Count -ne 3 -or
        ($drained | ConvertTo-Json -Depth 12) -match '"draft"|_claude_input|private bookkeeping|source_uuid'){
        throw 'Claude transcript failed to replace the pending bubbles exactly once'
    }
    Write-Host 'PASS. Three Claude follow-ups survived an API swap and resolved to the right transcript rows without replay.'
    for($i=0;$i -lt 75 -and $drained.state -eq 'Running';$i++){
        Start-Sleep -Milliseconds 100
        $drained=Invoke-DesktopApi $readClaude
    }
    $again=Invoke-DesktopApi @{op='send';id=$testClaude.id;prompt='continue';request_id=(New-RequestId)}
    if($again.status -ne 'accepted' -or (Wait-Answer $testClaude.id 'resumed').answer -ne 'resumed-claude'){
        throw 'Could not resume the original Claude session with the expected permissions'
    }
    Write-Host "PASS. Host, Codex sandbox and Claude launch flags for new and resumed chats agreed on $Mode."
    Write-Host 'PASS. Home quotas, caching, filtering and Windows resource samples verified. Original provider PIDs survived API replacement, rollback and crash recovery. WebSocket, questions, ordered folders, terminal messages, unread state, activity order, cross-client steering, recorded receipt, deduplication and catch-up verified.'
}finally{
    if(!$process.HasExited){$process.Kill();$null=$process.WaitForExit(5000)}
    $process.Dispose()
    $path=[IO.Path]::GetFullPath($tmp)
    if ([IO.Path]::GetDirectoryName($path) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($path) -match '^nightwire-swap-[0-9a-f]{32}$'){
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
    }
}
