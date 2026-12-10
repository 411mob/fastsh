import importlib.util, json, pathlib, subprocess, tempfile, unittest, shutil

ROOT=pathlib.Path(__file__).resolve().parents[2]
spec=importlib.util.spec_from_file_location('summarize_agy',ROOT/'bench/summarize.py')
summarize=importlib.util.module_from_spec(spec); spec.loader.exec_module(summarize)
URL=summarize.C_URLS[0]

class AgyTests(unittest.TestCase):
    def run_runner(self, root, args, home, extra_env=None):
        import os
        env={**os.environ,'HOME':str(home),'BENCH_OUT_DIR':str(home/'out')}
        if extra_env: env.update(extra_env)
        if '--base' not in args: args=[*args,'--base','HEAD']
        return subprocess.run([str(root/'bench/run.sh'),*args],cwd=root,env=env,capture_output=True,text=True)
    def test_global_mcp_guard(self):
        with tempfile.TemporaryDirectory() as t:
            home=pathlib.Path(t); cfg=home/'.gemini/config/mcp_config.json'; cfg.parent.mkdir(parents=True)
            args=['--tool','agy','--task','A','--trial','1','--label','baseline','--dry-run']
            for content,expected in [('not-json',5),('[]',5),('"other"',5),('1',5),('null',5),('{"mcpServers":{"global":{"command":"x"}}}',5),('',0),('{"mcpServers":{}}',0),('{"mcpServers":{"global":{}}}',0)]:
                cfg.write_text(content); env={'BENCH_AGY_ALLOW_GLOBAL_MCP':'1'} if expected==0 and content.startswith('{"mcpServers":{"global"') else {}
                r=self.run_runner(ROOT,args,home,env); self.assertEqual(r.returncode,expected,r.stderr)
            cfg.write_text('{"mcpServers":{"global":{}}}'); r=self.run_runner(ROOT,args,home); self.assertEqual(r.returncode,5); self.assertIn('global MCP config is not empty',r.stderr)
    def test_lite_bin_override_dry_and_real(self):
        with tempfile.TemporaryDirectory() as t:
            home=pathlib.Path(t); (home/'.gemini/config').mkdir(parents=True)
            common=['--tool','agy','--task','A','--trial','1','--label','lite']
            r=self.run_runner(ROOT,common+['--dry-run'],home,{'BENCH_LITE_BIN':'/nonexistent'}); self.assertEqual(r.returncode,0,r.stderr)
            r=self.run_runner(ROOT,common,home,{'BENCH_LITE_BIN':'/nonexistent'}); self.assertEqual(r.returncode,4,r.stderr)
    def parse(self, events, task='A', tool='agy', exit_code='0'):
        td=tempfile.TemporaryDirectory(); p=pathlib.Path(td.name); raw=p/'raw'; raw.write_text(events if isinstance(events,str) else ''.join(json.dumps(e)+'\n' for e in events)); out=p/'out'
        cmd=['python3','-I',str(ROOT/'bench/summarize.py'),'parse','--raw',str(raw),'--out',str(out),'--grade','{"pass":true}', '--tool',tool,'--task',task,'--trial','1','--label','label','--base','base','--runner','runner','--model','model','--version','version','--permission-mode','mode','--started','start','--ended','end','--elapsed','1','--exit-code',exit_code,'--timed-out','0','--dry-run','0','--command','','--wall-start','0','--wall-end','1','--workspace-mode','archive']
        subprocess.run(cmd,check=True,capture_output=True); return td,json.loads(out.read_text())
    def reparse(self, raw_text, initial=None):
        td=tempfile.TemporaryDirectory(); p=pathlib.Path(td.name); rawdir=p/'raw'; rawdir.mkdir(); results=p/'results'; results.mkdir()
        (rawdir/'agy-A-1.jsonl').write_text(raw_text)
        result=results/'agy-A-1.json'; result.write_text(json.dumps(initial or {'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True}}))
        subprocess.run(['python3','-I',str(ROOT/'bench/summarize.py'),'reparse','baseline','--raw-dir',str(rawdir),'--results-dir',str(results)],check=True)
        output=result.read_text(); parsed=json.loads(output,parse_constant=lambda value: (_ for _ in ()).throw(ValueError(value)))
        return td,parsed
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
                home=pathlib.Path(out)/'home'; (home/'.gemini/config').mkdir(parents=True)
                p=subprocess.run([str(ROOT/'bench/run.sh'),'--tool','agy','--task','A','--trial','1','--label',label,'--base','HEAD','--dry-run','--keep'],env={**__import__('os').environ,'BENCH_OUT_DIR':out,'HOME':str(home)},capture_output=True,text=True,check=True)
                ws=pathlib.Path(p.stderr.split('kept workspace: ',1)[1].strip()); self.addCleanup(shutil.rmtree,ws.parent,ignore_errors=True)
                self.assertFalse((ws/'.agents').exists()); command=json.loads((pathlib.Path(out)/'agy-A-1.json').read_text())['command']
                for flag in ('--sandbox','--mode accept-edits','stream-json'): self.assertIn(flag,command)
                if label=='lite': self.assertIn('mcp\\(fastsh-lite/run_batch\\)',command); self.assertIn('/.agents/mcp_config.json',(ws/'.git/info/exclude').read_text())
    def test_preexisting_workspace_config_restore_and_normal_cleanup(self):
        with tempfile.TemporaryDirectory() as t:
            parent=pathlib.Path(t); clone=parent/'repo'; subprocess.run(['git','clone','-q',str(ROOT),str(clone)],check=True)
            subprocess.run(['git','-C',str(clone),'config','user.name','test'],check=True); subprocess.run(['git','-C',str(clone),'config','user.email','test@localhost'],check=True)
            shutil.copy2(ROOT/'bench/run.sh',clone/'bench/run.sh')
            agents=clone/'.agents'; agents.mkdir(); (agents/'mcp_config.json').write_text('ORIG'); subprocess.run(['git','-C',str(clone),'add','bench/run.sh'],check=True); subprocess.run(['git','-C',str(clone),'add','-f','.agents/mcp_config.json'],check=True); subprocess.run(['git','-C',str(clone),'commit','-qm','fixture config'],check=True); self.assertIn('.agents/mcp_config.json',subprocess.check_output(['git','-C',str(clone),'ls-tree','-r','--name-only','HEAD'],text=True))
            bindir=parent/'bin'; bindir.mkdir(); stub=bindir/'agy'; log=parent/'version.log'
            stub.write_text('#!/bin/sh\nif [ "$1" = "--version" ]; then [ -f .agents/mcp_config.json ] && echo present >> "$AGY_VERSION_LOG" || echo absent >> "$AGY_VERSION_LOG"; echo stub; exit 0; fi\necho \'{"event":"result","result":{"status":"SUCCESS"}}\'\n'); stub.chmod(0o755)
            home=parent/'home'; (home/'.gemini/config').mkdir(parents=True)
            for label in ('baseline','lite'):
                args=['--tool','agy','--task','A','--trial','1','--label',label,'--base','HEAD','--keep']
                p=self.run_runner(clone,args,home,{'PATH':str(bindir)+':'+__import__('os').environ['PATH'],'AGY_VERSION_LOG':str(log),'BENCH_LITE_BIN':str(stub)})
                self.assertEqual(p.returncode,0,p.stderr); ws=pathlib.Path(p.stderr.split('kept workspace: ',1)[1].strip()); self.addCleanup(shutil.rmtree,ws.parent,ignore_errors=True)
                self.assertEqual((ws/'.agents/mcp_config.json').read_text(),'ORIG')
            self.assertEqual(log.read_text().splitlines(),['present','present'])
            # A normal archive without an existing .agents file is cleaned before --version.
            env={'PATH':str(bindir)+':'+__import__('os').environ['PATH'],'AGY_VERSION_LOG':str(log),'BENCH_LITE_BIN':str(stub)}
            p=self.run_runner(ROOT,['--tool','agy','--task','A','--trial','1','--label','lite','--keep'],home,env)
            self.assertEqual(p.returncode,0,p.stderr); ws=pathlib.Path(p.stderr.split('kept workspace: ',1)[1].strip()); self.addCleanup(shutil.rmtree,ws.parent,ignore_errors=True)
            self.assertFalse((ws/'.agents').exists()); self.assertEqual(log.read_text().splitlines()[-1],'absent')
    def test_broken_workspace_config_symlink_is_restored(self):
        import os
        with tempfile.TemporaryDirectory() as t:
            parent=pathlib.Path(t); clone=parent/'repo'; subprocess.run(['git','clone','-q',str(ROOT),str(clone)],check=True)
            subprocess.run(['git','-C',str(clone),'config','user.name','test'],check=True); subprocess.run(['git','-C',str(clone),'config','user.email','test@localhost'],check=True)
            shutil.copy2(ROOT/'bench/run.sh',clone/'bench/run.sh')
            agents=clone/'.agents'; agents.mkdir(); os.symlink('../missing-target',agents/'mcp_config.json')
            subprocess.run(['git','-C',str(clone),'add','bench/run.sh'],check=True); subprocess.run(['git','-C',str(clone),'add','-f','.agents/mcp_config.json'],check=True); subprocess.run(['git','-C',str(clone),'commit','-qm','fixture broken config symlink'],check=True)
            bindir=parent/'bin'; bindir.mkdir(); stub=bindir/'agy'; stub.write_text('#!/bin/sh\nif [ "$1" = "--version" ]; then echo stub; exit 0; fi\necho \'{"event":"result","result":{"status":"SUCCESS"}}\'\n'); stub.chmod(0o755)
            home=parent/'home'; (home/'.gemini/config').mkdir(parents=True)
            for label in ('baseline','lite'):
                p=self.run_runner(clone,['--tool','agy','--task','A','--trial','1','--label',label,'--base','HEAD','--keep'],home,{'PATH':str(bindir)+':'+os.environ['PATH'],'BENCH_LITE_BIN':str(stub)})
                self.assertEqual(p.returncode,0,p.stderr); ws=pathlib.Path(p.stderr.split('kept workspace: ',1)[1].strip()); self.addCleanup(shutil.rmtree,ws.parent,ignore_errors=True)
                config=ws/'.agents/mcp_config.json'; self.assertTrue(config.is_symlink()); self.assertEqual(os.readlink(config),'../missing-target'); self.assertFalse((ws/'missing-target').exists())
                grade=json.loads(subprocess.check_output([str(clone/'bench/grade.sh'),'A',str(ws)],text=True)); item=next(x for x in grade['items'] if x['id']=='no_changes_outside_crate'); self.assertTrue(item['ok'])
    def test_r015_tool_allowlist_and_null_step_index(self):
        ev=self.run_events([{'step_type':'tool','step_index':1,'state':'DONE','tool_name':'custom_secret_tool'}, {'step_type':'tool','step_index':None,'state':'DONE','tool_name':'run_command'}],[{'event':'result','result':{'status':'SUCCESS'}}]); raw=''.join(json.dumps(e)+'\n' for e in ev)
        td,o=self.parse(ev); self.addCleanup(td.cleanup); text=json.dumps(o); self.assertNotIn('custom_secret_tool',text); self.assertIn('malformed agy tool_name',o['parse_warnings']); self.assertIn('malformed agy step_index',o['parse_warnings']); self.assertEqual(o['tool_calls'],0)
        initial={'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True},'turns':99,'tool_calls':88,'model_reported':'existing-model'}
        td,o=self.reparse(raw,initial); self.addCleanup(td.cleanup); text=json.dumps(o); self.assertNotIn('custom_secret_tool',text); self.assertIn('malformed agy tool_name',o['parse_warnings']); self.assertIn('malformed agy step_index',o['parse_warnings']); self.assertEqual((o['turns'],o['tool_calls'],o['model_reported']),(99,88,'existing-model'))
    def test_r015_malformed_tool_payloads_do_not_break_terminal_status(self):
        steps=[{'step_type':'tool','step_index':1,'state':'DONE','tool_name':'search_web','tool_info':{'parameters':{},'output':{'a':1}}}, {'step_type':'tool','step_index':2,'state':'DONE','tool_name':'call_mcp_tool','tool_info':{'parameters':{'ServerName':'fastsh-lite','ToolName':['fetch'],'Arguments':{'url':URL}},'output':'ok'}}]
        ev=self.run_events(steps,[{'event':'result','result':{'status':'SUCCESS'}}]); raw=''.join(json.dumps(e)+'\n' for e in ev)
        for mode in ('parse','reparse'):
            td,o=self.parse(ev) if mode=='parse' else self.reparse(raw); self.addCleanup(td.cleanup); self.assertTrue(o['terminal_ok']); self.assertTrue(o['completed']); self.assertIn('malformed agy tool_info',o['parse_warnings']); self.assertIn('malformed mcp_tool_call tool',o['parse_warnings'])
    def test_r015_nonfinite_usage_is_not_serialized(self):
        raw='{"event":"result","result":{"status":"SUCCESS","usage":{"input_tokens":1e999}}}'
        td,o=self.parse(raw); self.addCleanup(td.cleanup); encoded=json.dumps(o,allow_nan=False); self.assertNotIn('Infinity',encoded); self.assertIsNone(o['tokens']['input']); self.assertIsNone(o['tokens']['input_total']); self.assertIn('invalid agy usage field',o['parse_warnings'])
        measured={'input':23,'output':11,'cache_read':5,'cache_write':None,'input_total':28}
        td,o=self.reparse(raw,{'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True},'tokens':measured}); self.addCleanup(td.cleanup); self.assertEqual(o['tokens'],measured); self.assertNotIn('Infinity',json.dumps(o,allow_nan=False))
    def test_malformed_tool_names_and_models_are_redacted(self):
        steps=[{'step_type':'tool','step_index':1,'state':'DONE','tool_name':'/'+'Users/SECRET-PATH/x'}, {'step_type':'tool','step_index':2,'state':'DONE','tool_name':123}]
        events=self.run_events(steps,[{'event':'result','result':{'status':'SUCCESS'}}]); raw=''.join(json.dumps(e)+'\n' for e in events)
        td,o=self.parse(events); self.addCleanup(td.cleanup); self.assertIsNone(o['tool_breakdown']); self.assertEqual(o['tool_calls'],0); self.assertIn('malformed agy tool_name',o['parse_warnings']); self.assertNotIn('SECRET-PATH',json.dumps(o))
        td,o=self.reparse(raw); self.addCleanup(td.cleanup); self.assertIsNone(o['tool_breakdown']); self.assertIn('malformed agy tool_name',o['parse_warnings']); self.assertNotIn('SECRET-PATH',json.dumps(o))
        for model,sentinel in [({'k':'SECRET-MODEL'},'SECRET-MODEL'),('a/b c','a/b c')]:
            events=[{'event':'init','init':{'model':model}},{'event':'result','result':{'status':'SUCCESS'}}]; raw=''.join(json.dumps(e)+'\n' for e in events)
            td,o=self.parse(events); self.addCleanup(td.cleanup); self.assertIsNone(o['model_reported']); self.assertIn('invalid agy model',o['parse_warnings']); self.assertNotIn(sentinel,json.dumps(o))
            td,o=self.reparse(raw,{'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True},'model_reported':None}); self.addCleanup(td.cleanup); self.assertIsNone(o['model_reported']); self.assertNotIn(sentinel,json.dumps(o))
    def test_single_object_result_and_missing_or_invalid_step_indices(self):
        raw=json.dumps({'event':'result','result':{'status':'SUCCESS'}})
        td,o=self.parse(raw); self.addCleanup(td.cleanup); self.assertTrue(o['terminal_ok']); self.assertTrue(o['completed'])
        td,o=self.reparse(raw,{'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True},'turns':7,'tool_calls':8,'model_reported':'kept'}); self.addCleanup(td.cleanup); self.assertTrue(o['terminal_ok']); self.assertTrue(o['completed']); self.assertEqual((o['turns'],o['tool_calls'],o['model_reported']),(7,8,'kept'))
        steps=[{'step_type':'agent_response','state':'DONE'}, {'step_type':'agent_response','state':'DONE'}, {'step_type':'tool','tool_name':'run_command','state':'DONE'}, {'step_type':'tool','tool_name':'search_web','state':'DONE'}, {'step_type':'tool','step_index':[1],'tool_name':'read_file','state':'DONE'}]
        events=self.run_events(steps,[{'event':'result','result':{'status':'SUCCESS'}}]); raw=''.join(json.dumps(e)+'\n' for e in events)
        td,o=self.parse(events); self.addCleanup(td.cleanup); self.assertTrue(o['completed']); self.assertEqual(o['turns'],2); self.assertEqual(o['tool_calls'],2); self.assertIn('malformed agy step_index',o['parse_warnings'])
        td,o=self.reparse(raw,{'tool':'agy','task':'A','exit_code':0,'timed_out':False,'grade':{'pass':True},'turns':22,'tool_calls':33,'model_reported':'preserved'}); self.addCleanup(td.cleanup); self.assertTrue(o['completed']); self.assertEqual((o['turns'],o['tool_calls'],o['model_reported']),(22,33,'preserved')); self.assertIn('malformed agy step_index',o['parse_warnings'])
