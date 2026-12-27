"""Smoke test packaged Python and TypeScript navigation with an isolated project."""
import asyncio,os,sys,tempfile
from pathlib import Path
base=Path(sys.argv[1]).resolve()
sys.path.insert(0,str(base/'server'))
import workspace_intelligence as w
async def run(language, root):
    cmd=w.language_command(root,language,dict(os.environ))
    assert cmd and Path(cmd[0]).is_relative_to(base), cmd
    p=await asyncio.create_subprocess_exec(*cmd,cwd=root,stdin=asyncio.subprocess.PIPE,stdout=asyncio.subprocess.PIPE)
    async def rpc(method,params,i=None):
        msg=dict(jsonrpc='2.0',method=method,params=params)
        if i:msg['id']=i
        await w.write_message(p.stdin,msg)
        while i:
            res=await asyncio.wait_for(w.read_message(p.stdout),20)
            assert res,res
            if res.get('id')==i:
                assert 'result' in res,res
                return res['result']
    try:
        py=language=='python'
        f=root/('sample.py' if py else 'sample.ts')
        content='def example(): return 1\nexample()\n' if py else 'function example(){ return 1 }\nexample()\n'
        f.write_text(content)
        await rpc('initialize',dict(processId=os.getpid(),rootUri=root.as_uri(),capabilities={}),1)
        await rpc('initialized',{})
        await rpc('textDocument/didOpen',dict(textDocument=dict(uri=f.as_uri(),languageId=language,version=1,text=content)))
        found=await rpc('textDocument/definition',dict(textDocument=dict(uri=f.as_uri()),position=dict(line=1,character=3)),2)
        assert found and found[0]['range']['start']['line']==0,found
        print(language,'definition OK',flush=True)
    finally:
        await w.stop_process(p)
async def main():
    with tempfile.TemporaryDirectory() as t:
        for lang in ['python','typescript']:await run(lang,Path(t))
        # Windows releases the child tsserver working directory asynchronously.
        await asyncio.sleep(1)
asyncio.run(main())
