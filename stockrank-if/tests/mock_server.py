"""Contract test double for the demo only. Writes no files and has no live mode."""
import sys, json, math, copy
from pathlib import Path
from datetime import datetime
from urllib.parse import urlsplit
from jsonschema import Draft202012Validator as Check

ROOT=Path(__file__).resolve().parents[1]
def load(name):
    return json.loads((ROOT/name).read_text(encoding='utf-8'))
tools=load('spec/tools.json')
ctx=load('examples/context.json')
client=sys.argv[1]
if client not in ('claude','codex') or ctx['mode']!='demo':
    raise SystemExit(2)
stored=None
def run(name,a):
    global stored
    tool=next(t for t in tools if t['name']==name)
    if not Check(tool["inputSchema"]).is_valid(a):
        raise ValueError('SCHEMA')
    if name=='get_analysis_context':return ctx
    key={k:ctx[k] for k in ['run_id','snapshot_id']}
    if any(a[k]!=v for k,v in key.items()):raise ValueError('STALE_CONTEXT')
    def receipt():
        return dict(**key,client=client,mode='demo',state='queued' if stored else 'not_submitted',receipt_id=f"{ctx['run_id']}.{ctx['snapshot_id']}.{client}")
    if name=='get_review_status':return receipt()
    cs={c['code']:c for c in ctx['candidates']}
    if len(a['reviews'])!=len(cs):raise ValueError('COVERAGE')
    seen=set()
    rows=[]
    for row in a['reviews']:
        c=row['code']
        if c in seen:raise ValueError('DUPLICATE_CODE')
        if c not in cs:raise ValueError('UNKNOWN_CODE')
        seen.add(c)
        d=row['decision']
        ta,tb=row['target_delta_bp'],row['trade_delta_bp']
        if (d=='adjust')!=bool(ta or tb):raise ValueError('BAD_DELTA')
        if d in ['exclude','adjust'] and not row['sources']:raise ValueError('NO_SOURCE')
        if not row['reason'].strip():raise ValueError('NO_REASON')
        for src in row['sources']:
            try:ts=datetime.fromisoformat(src['published_at'])
            except ValueError:raise ValueError('BAD_TIME')
            if not datetime.fromisoformat(ctx['news_from'])<ts<=datetime.fromisoformat(ctx['news_cutoff']):raise ValueError('SOURCE_TIME')
            u=urlsplit(src['url'])
            if u.scheme!='https' or '.' not in (u.hostname or '') or u.username or u.password:raise ValueError('BAD_URL')
        b=cs[c]
        net=b['base_trade_bp']+tb-ctx['fee_bp']
        if net+ctx['fee_bp'] < -10000:raise ValueError('BAD_RETURN')
        rows.append(dict(code=c,decision=d,target_yen=round(b['base_target_yen']*(1+ta/10000),2),net_bp=net,eligible=d!='exclude' and net>ctx['risk_weight']*b['sigma_bp']*math.sqrt(5)))
    if name=='preview_review':return dict(**key,mode='demo',rows=rows)
    if stored and stored!=a:raise ValueError('CONFLICT')
    stored=copy.deepcopy(a)
    return receipt()
for ln in sys.stdin:
    m=json.loads(ln)
    if 'id' not in m:continue
    r=dict(jsonrpc='2.0',id=m['id'])
    method=m['method']
    if method=='initialize':
        version=m['params']['protocolVersion']
        r['result']=dict(protocolVersion=version if version in ['2025-06-18','2025-11-25'] else '2025-11-25',serverInfo=dict(name='stockrank-mock',version='0.1.0'),capabilities=dict(tools=dict(listChanged=False)))
    elif method=='tools/list':r['result']=dict(tools=tools)
    elif method=='ping':r['result']={}
    elif method=='tools/call':
        try:
            x=run(m['params']['name'],m['params'].get('arguments',{}))
            r['result']=dict(isError=False,structuredContent=x,content=[dict(type='text',text=json.dumps(x,ensure_ascii=False))])
        except ValueError as e:r['result']=dict(isError=True,content=[dict(type='text',text=str(e))])
        except StopIteration:r['error']=dict(code=-32602,message='Unknown tool')
    else:r['error']=dict(code=-32601,message='Method not found')
    print(json.dumps(r,ensure_ascii=False),flush=True)
