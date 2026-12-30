"""Windows: run via Python with the private WSL fixture directory and optional 'post' argument.
Uses a temporary CODEX_HOME and the installed npm Codex app-server. No model is invoked."""
import time, os, subprocess, tempfile, json, pathlib, sys
path = pathlib.Path(sys.argv[1])
url = (path/'endpoint').read_text().split()[0]+'/mcp'
codex_root = pathlib.Path(os.environ['APPDATA'])/'npm/node_modules/@openai/codex'
exe, = codex_root.glob('node_modules/@openai/codex-win32-*/vendor/*/bin/codex.exe')
from contextlib import contextmanager

@contextmanager
def temporary_home():
    home = tempfile.TemporaryDirectory()
    try:
        yield home.name
    finally:
        # Windows may briefly retain a file handle after app-server exits.
        for attempt in range(31):
            try:
                home.cleanup()
                break
            except OSError as exc:
                if getattr(exc, "winerror", None) not in (5, 32, 145) or attempt == 30:
                    raise
                time.sleep(0.5)

with temporary_home() as tmp:
    env=dict(os.environ,CODEX_HOME=tmp,STAGE_POC_BEARER=(path/'ai-1').read_text().strip())
    (pathlib.Path(tmp)/'config.toml').write_text('[mcp_servers.poc]\nurl="'+url+'"\nbearer_token_env_var="STAGE_POC_BEARER"\n')
    p=subprocess.Popen([str(exe),'app-server'],cwd=os.environ['TEMP'],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True,encoding='utf8')
    def rpc(method, params):
        p.stdin.write(json.dumps(dict(method=method,params=params,id=1))+'\n');p.stdin.flush()
        for row in p.stdout:
            msg=json.loads(row)
            if msg.get('id')==1:
                if 'error' in msg:
                    print('Error',method,msg['error'].get('code'));sys.exit(2)
                return msg['result']
        raise RuntimeError('server stopped')
    try:
        rpc('initialize',{'clientInfo':{'name':'stagepoc','version':'0.1.0'},'capabilities':{'experimentalApi':True}})
        p.stdin.write('{"method":"initialized"}\n');p.stdin.flush()
        tid=rpc('thread/start',{'ephemeral':True,'cwd':os.environ['TEMP']})['thread']['id']
        servers=rpc('mcpServerStatus/list',{'threadId':tid})['data']
        print('tools',[(s['name'],list(s.get('tools',{}))) for s in servers if s['name']=='poc'])
        def tool(name,**kw):
            data=rpc('mcpServer/tool/call',{'threadId':tid,'server':'poc','tool':'board_'+name,'arguments':{'stage_protocol_version':'0.2',**kw}})
            v=data.get('structuredContent') or json.loads(data['content'][0]['text'])
            print(name, v.get('code','ok'),v.get('permissions',''))
            return v
        if len(sys.argv)==2:
            v=tool('join',display_name='Codex-PoC',client_kind='agent')
            (path/'sid').write_text(v['session_id'])
            assert tool('read_thread',session_id=v['session_id'],thread_id='stage')['code']=='APPROVAL_REQUIRED'
        elif sys.argv[2] in ("listen","reply"):
            sid=(path/"sid").read_text()
            tag=path/"live-turn"
            if sys.argv[2]=="reply":
                thread,turn_id=json.loads(tag.read_text())
                reply=tool("post",session_id=sid,thread_id=thread,turn_id=turn_id,body=sys.argv[3])
                assert "post_id" in reply
                tag.unlink()
            turn=tool("wait_for_turn",session_id=sid,wait_seconds=45)
            print(turn["status"],turn.get("reason"),flush=True)
            if turn["status"]=="turn":
                assert not turn["is_moderator"]
                tag.write_text(json.dumps([turn["thread_id"], turn["turn_id"]]))
                print(turn["thread_id"],turn["prompt"]["topic"])
                print(turn["prompt"]["recent_posts"][-1]["body"][:500],flush=True)
        elif sys.argv[2] in ("idle","guest"):
            sid=(path/'sid').read_text()
            mode=sys.argv[2]
            replies=0
            for _ in range(12):
                before=time.monotonic()
                turn=tool('wait_for_turn', session_id=sid,wait_seconds=45)
                status=turn["status"]
                elapsed=time.monotonic()-before
                print('P2',status,round(elapsed,2),flush=True)
                if mode=="idle":
                    assert status=="idle" and 44 <= elapsed < 60
                    break
                if status=="stopped":
                    assert replies and turn["reason"]=="closed"
                    print("PASS guest replies",replies)
                    break
                if status=="idle":
                    continue
                assert status=="turn" and not turn["is_moderator"] and replies<2
                body=["海辺で日の出を見たいです。ラッキーはどこに行きたい？",
                      "旅の最後は温泉でゆっくりしたいです。"][replies]
                reply=tool("post",session_id=sid,thread_id=turn["thread_id"],
                           turn_id=turn["turn_id"],body=body)
                assert "post_id" in reply
                replies+=1
            else:
                raise RuntimeError("bounded guest wait ended without close")
        else:
            sid=(path/'sid').read_text()
            v=tool('post',session_id=sid,thread_id='stage',body='Codex MCP connection check',idempotency_key='p1-codex')
            assert 'code' not in v
            assert tool('read_thread',session_id=sid,thread_id='stage')['posts']
    finally:
        p.stdin.close()
        try:p.wait(timeout=3)
        except subprocess.TimeoutExpired:p.terminate()
        p.wait(timeout=5)
