import importlib.util, json, pathlib, subprocess, tempfile, unittest, shutil

ROOT=pathlib.Path(__file__).resolve().parents[2]
spec=importlib.util.spec_from_file_location('summarize_agy',ROOT/'bench/summarize.py')
summarize=importlib.util.module_from_spec(spec); spec.loader.exec_module(summarize)
URL=summarize.C_URLS[0]

class AgyTests(unittest.TestCase):
    def parse(self, events, task='A', tool='agy', exit_code='0'):
        td=tempfile.TemporaryDirectory(); p=pathlib.Path(td.name); raw=p/'raw'; raw.write_text(''.join(json.dumps(e)+'\n' for e in events)); out=p/'out'
        cmd=['python3','-I',str(ROOT/'bench/summarize.py'),'parse','--raw',str(raw),'--out',str(out),'--grade','{"pass":true}', '--tool',tool,'--task',task,'--trial','1','--label','label','--base','base','--runner','runner','--model','model','--version','version','--permission-mode','mode','--started','start','--ended','end','--elapsed','1','--exit-code',exit_code,'--timed-out','0','--dry-run','0','--command','','--wall-start','0','--wall-end','1','--workspace-mode','archive']
        subprocess.run(cmd,check=True,capture_output=True); return td,json.loads(out.read_text())
    def run_events(self, toolsteps, extra=None):
        es=[{'event':'init','init':{'model':'reported-model'}}]
        es += [{'event':'step_update','step_update':s} for s in toolsteps]
        es += extra or []
        return es
    def test_usage_turns_denials(self):
        steps=[{'step_index':1,'step_type':'agent_response','state':'ACTIVE'},{'step_index':1,'step_type':'agent_response','state':'DONE'}, {'step_index':2,'step_type':'agent_response','state':'DONE'}, {'step_index':3,'step_type':'tool','state':'ACTIVE','tool_name':'run_command'}, {'step_index':3,'step_type':'tool','state':'DONE','tool_name':'run_command','tool_info':{}}]
        ev=self.run_events(steps,[{'event':'result','result':{'status':'SUCCESS','denied_actions':['a','b'],'usage':{'input_tokens':10,'cache_read_tokens':5,'output_tokens':2,'thinking_tokens':3}}}]); td,o=self.parse(ev); self.addCleanup(td.cleanup)
        self.assertTrue(o['terminal_ok']); self.assertTrue(o['completed']); self.assertEqual(o['model_reported'],'reported-model'); self.assertEqual(o['turns'],2); self.assertEqual(o['tool_calls'],1); self.assertEqual(o['tool_breakdown'],{'run_command':1}); self.assertEqual(o['permission_denials'],2); self.assertEqual(o['tokens'],{'input':10,'output':2,'cache_read':5,'cache_write':None,'input_total':15,'thinking':3})
        ev[-1]['result']['usage']['input_tokens']='secret'; td,o=self.parse(ev); self.addCleanup(td.cleanup); self.assertEqual(o['parse_warnings'].count('invalid agy usage field'),1); self.assertNotIn('secret',json.dumps(o))
    def test_status_mcp_and_url_tools(self):
        for result,ok in [({'status':'ERROR'},False),(None,False)]:
            ev=self.run_events([],([{'event':'result','result':result}] if result else [])); td,o=self.parse(ev); self.addCleanup(td.cleanup); self.assertEqual(o['terminal_ok'],ok)
        def step(i,name,params,output='',state='DONE'):
            return {'step_index':i,'step_type':'tool','state':state,'tool_name':name,'tool_info':{'parameters':params,'output':output}}
        ev=self.run_events([step(1,'call_mcp_tool',{'ServerName':'fastsh-lite','ToolName':'fetch','Arguments':{'url':URL}})], [{'event':'result','result':{'status':'SUCCESS'}}]); td,o=self.parse(ev,'C'); self.addCleanup(td.cleanup); self.assertEqual(o['mcp_breakdown']['fetch'],1); self.assertEqual(o['c_pages_opened']['count'],1)
        ev=self.run_events([step(1,'call_mcp_tool',{'ServerName':'fastsh-lite','ToolName':'fetch','Arguments':'SECRET-ARG-7f3c'})]); td,o=self.parse(ev); self.addCleanup(td.cleanup); self.assertIn('malformed mcp_tool_call arguments',o['parse_warnings']); self.assertNotIn('SECRET-ARG-7f3c',json.dumps(o))
        for code,opened in [('6',0),('0',1)]:
            ev=self.run_events([step(2,'run_command',{'CommandLine':f'curl {URL}'},f'Command exited with code {code}.')]); td,o=self.parse(ev,'C'); self.addCleanup(td.cleanup); self.assertEqual(o['c_pages_opened']['count'],opened)
        ev=self.run_events([step(3,'read_url_content',{'Url':URL}),step(4,'search_web',{},URL)]); td,o=self.parse(ev,'C'); self.addCleanup(td.cleanup); self.assertEqual(o['c_pages_opened']['count'],1); self.assertEqual(o['web_targets']['other_seen'],0)
    def test_reparse_summarize_and_runner(self):
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); raw=p/'agy-A-1.jsonl'; raw.write_text('{"event":"result","result":{"status":"SUCCESS"}}\n'); result=p/'agy-A-1.json'; result.write_text(json.dumps({'tool':'agy','task':'A','exit_code':0})); subprocess.run(['python3','-I',str(ROOT/'bench/summarize.py'),'reparse','x','--raw-dir',td,'--results-dir',td],check=True)
            from contextlib import redirect_stdout
            import io
            b=io.StringIO()
            with redirect_stdout(b): summarize.summarize('x',None,td)
            self.assertIn('| agy | A |',b.getvalue())
        for label in ('baseline','lite'):
            with tempfile.TemporaryDirectory() as out:
                p=subprocess.run([str(ROOT/'bench/run.sh'),'--tool','agy','--task','A','--trial','1','--label',label,'--dry-run','--keep'],env={**__import__('os').environ,'BENCH_OUT_DIR':out},capture_output=True,text=True,check=True)
                ws=pathlib.Path(p.stderr.split('kept workspace: ',1)[1].strip()); self.addCleanup(shutil.rmtree,ws.parent,ignore_errors=True)
                self.assertFalse((ws/'.agents').exists()); command=json.loads((pathlib.Path(out)/'agy-A-1.json').read_text())['command']
                for flag in ('--sandbox','--mode accept-edits','stream-json'): self.assertIn(flag,command)
                if label=='lite': self.assertIn('mcp\\(fastsh-lite/run_batch\\)',command); self.assertIn('/.agents/mcp_config.json',(ws/'.git/info/exclude').read_text())
