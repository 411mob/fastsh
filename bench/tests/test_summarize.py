import json, pathlib, subprocess, tempfile, unittest

ROOT=pathlib.Path(__file__).resolve().parents[2]

class ParseTests(unittest.TestCase):
    def parse(self, raw, tool='codex', task='A', exit_code='0'):
        d=tempfile.TemporaryDirectory(); p=pathlib.Path(d.name); rawpath=p/'raw'; rawpath.write_text(raw); out=p/'out'
        cmd=["python3","-I",str(ROOT/'bench/summarize.py'),"parse","--raw",str(rawpath),"--out",str(out),"--grade",'{"pass":true,"score":5,"max":5}',"--tool",tool,"--task",task,"--trial","1","--label","x","--base","x","--runner","x","--model","x","--version","x","--permission-mode","x","--started","x","--ended","x","--elapsed","1","--exit-code",exit_code,"--timed-out","0","--dry-run","0","--command","","--wall-start","0","--wall-end","1","--workspace-mode","x"]
        subprocess.run(cmd,check=True); return d,json.loads(out.read_text())
    def test_malformed_events_and_invalid_ipv6(self):
        cases=[("claude",[{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"curl 'http://[::1'"}}]}},{"type":"result","is_error":False}]),("codex",[{"type":"item.completed","item":{"type":"command_execution","command":"curl 'http://[::1'","exit_code":0}},{"type":"item.completed","item":"x"},{"type":"turn.completed"}]),("claude",[{"type":"assistant","message":{"content":"broken"}},{"type":"result","is_error":False}])]
        for tool,events in cases:
            d,o=self.parse("".join(json.dumps(e)+"\n" for e in events),tool); self.addCleanup(d.cleanup); self.assertTrue((pathlib.Path(d.name)/"out").exists())
    def test_claude_string_input_warning(self):
        raw=json.dumps({"type":"assistant","message":{"content":[{"type":"tool_use","name":"WebFetch","input":"secret"}]}})+"\n"+json.dumps({"type":"result","is_error":False})
        d,o=self.parse(raw,"claude"); self.addCleanup(d.cleanup); self.assertIn("malformed tool_use input",o["parse_warnings"])

    def test_mcp_breakdown_counts(self):
        claude=[{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__fastsh-lite__fetch"},{"type":"tool_use","name":"mcp__fastsh-lite__fetch"},{"type":"tool_use","name":"mcp__fastsh-lite__run_batch"}] }},{"type":"result","is_error":False}]
        _,o=self.parse("".join(json.dumps(e)+"\n" for e in claude),"claude"); self.assertEqual(o["mcp_breakdown"],{"fetch":2,"digest":0,"run_batch":1})
        codex=[{"type":"item.completed","item":{"type":"mcp_tool_call","server":"fastsh-lite","tool":t}} for t in ("fetch","digest")]+[{"type":"turn.completed"}]
        _,o=self.parse("".join(json.dumps(e)+"\n" for e in codex)); self.assertEqual(o["mcp_breakdown"],{"fetch":1,"digest":1,"run_batch":0})

    def test_terminal_failures_and_success(self):
        for tool,raw,expected in [("claude",'{"type":"system","subtype":"init"}\n',False),("codex",'{"type":"turn.failed","error":{"message":"x"}}\n',False),("claude",'{"type":"result","subtype":"success","is_error":false,"num_turns":1}\n',True)]:
            with tempfile.TemporaryDirectory() as td:
                d=pathlib.Path(td); (d/'raw').write_text(raw)
                out=d/'out'; cmd=["python3","-I",str(ROOT/'bench/summarize.py'),"parse","--raw",str(d/'raw'),"--out",str(out),"--grade",'{"pass":true,"score":5,"max":5}',"--tool",tool,"--task","A","--trial","1","--label","x","--base","x","--runner","x","--model","x","--version","x","--permission-mode","x","--started","x","--ended","x","--elapsed","1","--exit-code","0","--timed-out","0","--dry-run","0","--command","","--wall-start","0","--wall-end","1","--workspace-mode","x"]
                subprocess.run(cmd,check=True); obj=json.loads(out.read_text()); self.assertEqual(obj['completed'],expected); self.assertEqual(obj['terminal_ok'],expected)

    def test_claude_invalid_usage_value(self):
        raw=json.dumps({"type":"result","is_error":False,"usage":{"cache_read_input_tokens":"123"}})
        d,o=self.parse(raw,"claude"); self.addCleanup(d.cleanup)
        self.assertEqual(o["tokens"]["cache_read"],None); self.assertTrue(o["parse_warnings"])

    def test_reparse_continues_after_bad_arguments(self):
        import importlib.util
        spec=importlib.util.spec_from_file_location("summ",ROOT/"bench/summarize.py"); module=importlib.util.module_from_spec(spec); spec.loader.exec_module(module); url=module.C_URLS[0]
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); raw=p/"raw"; results=p/"results"; raw.mkdir(); results.mkdir()
            for stem,events in (("01",[{"type":"item.completed","item":{"type":"mcp_tool_call","server":"fastsh","tool":"fetch","arguments":"bad-secret"}},{"type":"turn.completed"}]),("02",[{"type":"item.completed","item":{"type":"mcp_tool_call","server":"fastsh","tool":"fetch","arguments":{"url":url},"status":"completed"}},{"type":"turn.completed"}])):
                (raw/(stem+".jsonl")).write_text("".join(json.dumps(e)+"\n" for e in events))
                (results/(stem+".json")).write_text(json.dumps({"tool":"codex","task":"C","exit_code":0}))
            cmd=["python3","-I",str(ROOT/"bench/summarize.py"),"reparse","x","--raw-dir",str(raw),"--results-dir",str(results)]
            result=subprocess.run(cmd,capture_output=True,text=True); self.assertEqual(result.returncode,0,result.stderr)
            one=json.loads((results/"01.json").read_text()); two=json.loads((results/"02.json").read_text())
            self.assertIn("malformed mcp_tool_call arguments",one["parse_warnings"]); self.assertNotIn(str(p),json.dumps(one)); self.assertNotIn("bad-secret",json.dumps(one))
            self.assertEqual(two["c_pages_opened"]["count"],1)

    def test_missing_raw(self):
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); out=p/'out'; cmd=["python3","-I",str(ROOT/'bench/summarize.py'),"parse","--raw",str(p/'missing'),"--out",str(out),"--grade",'{"pass":true}',"--tool","claude","--task","A","--trial","1","--label","x","--base","x","--runner","x","--model","x","--version","x","--permission-mode","x","--started","x","--ended","x","--elapsed","1","--exit-code","0","--timed-out","0","--dry-run","0","--command","","--wall-start","0","--wall-end","1","--workspace-mode","x"]
            result=subprocess.run(cmd,capture_output=True,text=True); self.assertEqual(result.returncode,0,result.stderr)
            self.assertTrue(out.exists()); raw=out.read_text(); o=json.loads(raw)
            self.assertEqual(o['parse_warnings'],['raw output missing']); self.assertFalse(o['completed']); self.assertNotIn(str(p),raw)

    def test_missing_raw_has_no_path_leak(self):
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); out=p/'out'; cmd=["python3","-I",str(ROOT/'bench/summarize.py'),"parse","--raw",str(p/'missing'),"--out",str(out),"--grade",'{"pass":true}',"--tool","claude","--task","A","--trial","1","--label","x","--base","x","--runner","x","--model","x","--version","x","--permission-mode","x","--started","x","--ended","x","--elapsed","1","--exit-code","0","--timed-out","0","--dry-run","0","--command","","--wall-start","0","--wall-end","1","--workspace-mode","x"]
            result=subprocess.run(cmd,capture_output=True,text=True); self.assertEqual(result.returncode,0,result.stderr)
            self.assertTrue(out.exists()); raw=out.read_text(); o=json.loads(raw)
            self.assertEqual(o['parse_warnings'],['raw output missing']); self.assertFalse(o['completed']); self.assertNotIn(str(p),raw)

    def test_web_fetch_and_shell_cases(self):
        import importlib.util
        spec=importlib.util.spec_from_file_location('summ',ROOT/'bench/summarize.py'); s=importlib.util.module_from_spec(spec); spec.loader.exec_module(s); u=s.C_URLS[0]
        cases=[('claude','C',[{'type':'assistant','message':{'content':[{'type':'tool_use','name':'mcp__fastsh-lite__fetch','id':'t1','input':{'url':u}}]}},{'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'t1'}]}},{'type':'result','is_error':False}],0,1),('codex','C',[{'type':'item.completed','item':{'type':'mcp_tool_call','server':'fastsh-lite','tool':'fetch','arguments':{'url':u},'status':'completed'}},{'type':'turn.completed'}],0,1),('codex','C',[{'type':'item.completed','item':{'type':'command_execution','command':f"/bin/zsh -lc \"printf '{u}'\"",'exit_code':0}},{'type':'turn.completed'}],0,0),('codex','C',[{'type':'item.completed','item':{'type':'command_execution','command':f'curl -s {u}','exit_code':6}},{'type':'turn.completed'}],6,0),('claude','C',[{'type':'assistant','message':{'content':[{'type':'tool_use','name':'WebFetch','id':'t1','input':{'url':u}}]}},{'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'t1','is_error':True}]}},{'type':'result','is_error':False}],0,0)]
        for tool,task,events,code,count in cases:
            d,o=self.parse(''.join(json.dumps(e)+'\n' for e in events),tool,task,str(code)); self.addCleanup(d.cleanup); self.assertEqual(o['c_pages_opened']['count'],count)
        self.assertEqual(len(o['web_targets']['attempted']),1)

    def test_url_scrubbing(self):
        _,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':'curl -s https://user:secret@example.com/path?token=abc','exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}))
        self.assertNotIn('secret',json.dumps(o)); self.assertNotIn('token=abc',json.dumps(o)); self.assertNotIn('example.com',json.dumps(o)); self.assertEqual(o['web_targets']['other_opened'],1)
        import importlib.util
        spec=importlib.util.spec_from_file_location('sumurl',ROOT/'bench/summarize.py'); s=importlib.util.module_from_spec(spec); spec.loader.exec_module(s); u=s.C_URLS[0]
        d,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':f'curl -s "{u}?x=1"','exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}),task='C'); self.addCleanup(d.cleanup)
        self.assertEqual(o['c_pages_opened']['count'],1); self.assertNotIn('x=1',json.dumps(o))
        command=f"/bin/zsh -lc \"curl -sL '{u}'\""
        d,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':command,'exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}),task='C'); self.addCleanup(d.cleanup)
        self.assertEqual(o['c_pages_opened']['count'],1)
        command=f"/bin/zsh -lc \"cd /tmp && curl -sL '{u}'\""
        d,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':command,'exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}),task='C'); self.addCleanup(d.cleanup)
        self.assertEqual(o['c_pages_opened']['count'],1)
        command=f"pwd; printf '%s' {u}"
        d,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':command,'exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}),task='C'); self.addCleanup(d.cleanup)
        self.assertEqual(o['c_pages_opened']['count'],0)
        command=f"/bin/zsh -lc \"cd /tmp\ncurl -sL '{u}'\""
        d,o=self.parse(json.dumps({'type':'item.completed','item':{'type':'command_execution','command':command,'exit_code':0}})+'\n'+json.dumps({'type':'turn.completed'}),task='C'); self.addCleanup(d.cleanup)
        self.assertEqual(o['c_pages_opened']['count'],1)

    def test_reparse_preserves_and_fills_workspace_mode(self):
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); raw=p/'codex-A-1.jsonl'; raw.write_text('{"type":"turn.completed"}\n')
            result=p/'codex-A-1.json'; initial={'tool':'codex','task':'A','exit_code':0,'workspace_mode':'archive-single-commit'}; result.write_text(json.dumps(initial))
            cmd=['python3','-I',str(ROOT/'bench/summarize.py'),'reparse','baseline','--raw-dir',td,'--results-dir',td]; subprocess.run(cmd,check=True)
            self.assertEqual(json.loads(result.read_text())['workspace_mode'],'archive-single-commit')
            initial.pop('workspace_mode'); result.write_text(json.dumps(initial)); subprocess.run(cmd,check=True)
            self.assertEqual(json.loads(result.read_text())['workspace_mode'],'clone-with-history')

if __name__=='__main__': unittest.main()
