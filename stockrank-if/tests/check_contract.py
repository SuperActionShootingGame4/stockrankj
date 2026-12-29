"""Run against an in-memory test double, or pass the absolute Rust binary path."""
from pathlib import Path
import sys, tempfile, json, asyncio, copy, tomllib
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client
from jsonschema import Draft202012Validator as Check

ROOT=Path(__file__).resolve().parents[1]
def load(n):return json.loads((ROOT/n).read_text(encoding='utf-8'))
tools=load('spec/tools.json')
expected={t['name']:t for t in tools}
cx=load('examples/context.json')
rv=load('examples/review.json')
key={k:cx[k] for k in ['run_id','snapshot_id']}
def prepare():
    for t in tools:
        for k in ['inputSchema','outputSchema']:Check.check_schema(t[k])
    for n,v in [('context',cx),('review',rv)]:
        sc=load('spec/'+n+'.schema.json')
        Check(sc).validate(v);sc.pop('$schema')
        assert sc==(tools[0]['outputSchema'] if n=='context' else tools[1]['inputSchema'])
    assert tools[1]['inputSchema']==tools[2]['inputSchema']
    assert set(tomllib.loads((ROOT/'clients/codex.toml').read_text())['mcp_servers']['stockrank']['enabled_tools'])==set(expected)
    assert load('clients/claude.json')['mcpServers']['stockrank']['args'][1]=='claude'
async def check(client,storage):
    command,args=(sys.executable,[str(ROOT/'tests/mock_server.py'),client]) if len(sys.argv)==1 else (str(Path(sys.argv[1]).resolve()),['--client',client,'--demo-dir',storage])
    tested=[]
    async with stdio_client(StdioServerParameters(command=command,args=args)) as (r,w):
        async with ClientSession(r,w) as s:
            init=await s.initialize()
            assert {t.name for t in (await s.list_tools()).tools}==set(expected)
            async def call(n,a,err=None):
                x=await s.call_tool(n,a)
                tested.append(err or n)
                if err:
                    assert x.isError and x.content[0].text==err,x
                    return
                assert not x.isError,x
                Check(expected[n]['outputSchema']).validate(x.structuredContent)
                assert json.loads(x.content[0].text)==x.structuredContent
                return x.structuredContent
            assert await call('get_analysis_context',{})==cx
            assert (await call('get_review_status',key))['state']=='not_submitted'
            view=await call('preview_review',rv)
            assert view['rows'][0]==dict(code='111A0',decision='adjust',target_yen=2050.3,net_bp=90,eligible=True)
            assert view['rows'][1]['eligible']==False and view['rows'][2]['net_bp']==75
            assert (await call('get_review_status',key))['state']=='not_submitted'
            for err,path,val in [
                ('STALE_CONTEXT',['run_id'],'old'),
                ('STALE_CONTEXT',['snapshot_id'],'r02'),
                ('COVERAGE',['reviews'],rv['reviews'][:-1]),
                ('DUPLICATE_CODE',['reviews',1,'code'],'111A0'),
                ('UNKNOWN_CODE',['reviews',0,'code'],'777A0'),
                ('SCHEMA',['reviews',0,'target_delta_bp'],201),
                ('SCHEMA',['reviews',0,'trade_delta_bp'],-201),
                ('BAD_DELTA',['reviews',2,'trade_delta_bp'],1),
                ('NO_SOURCE',['reviews',0,'sources'],[]),
                ('NO_SOURCE',['reviews',1,'sources'],[]),
                ('SOURCE_TIME',['reviews',0,'sources',0,'published_at'],cx['news_from']),
                ('SOURCE_TIME',['reviews',0,'sources',0,'published_at'],'2026-12-14T08:00:01+09:00'),
                ('BAD_TIME',['reviews',0,'sources',0,'published_at'],'2026-12-44T08:00:01+09:00'),
                ('NO_REASON',['reviews',1,'reason'],'   '),
                ('SCHEMA',['path'],'/not/accepted'),
                ('SCHEMA',['reviews',0,'sources',0,'url'],'file:///tmp/abc'),
                ('BAD_URL',['reviews',0,'sources',0,'url'],'https://user@host.example.org/x')
            ]:
                inp=copy.deepcopy(rv)
                cur=inp
                for k in path[:-1]:cur=cur[k]
                cur[path[-1]]=val
                await call('submit_review',inp,err)
            assert (await call('get_review_status',key))['state']=='not_submitted'
            a=await call('submit_review',rv)
            assert a['client']==client and a['state']=='queued'
            assert a==await call('submit_review',rv)
            assert a==await call('get_review_status',key)
            await call('submit_review',dict(rv,market_summary='改変'),"CONFLICT")
            print(init.serverInfo.name,client,len(tested),'calls passed',a['receipt_id'])
async def main():
    prepare()
    # 試験の一時領域は自動で消さず、プロジェクト内に残す。
    work=ROOT.parent/'.work/test'
    work.mkdir(parents=True,exist_ok=True)
    d=tempfile.mkdtemp(dir=work)
    for name in ['codex','claude']:await check(name,d)
    if len(sys.argv)>1:
        assert len(list(Path(d,'demo-queue').glob('*.json')))==2
if __name__=='__main__':asyncio.run(main())
