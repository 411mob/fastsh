import importlib.util, pathlib, subprocess, tempfile, unittest
spec=importlib.util.spec_from_file_location('grade',pathlib.Path(__file__).resolve().parents[1]/'grade.py'); grade=importlib.util.module_from_spec(spec); spec.loader.exec_module(grade)
changed_paths=grade.changed_paths

class ChangedPaths(unittest.TestCase):
    def repo(self):
        td=tempfile.TemporaryDirectory(); p=pathlib.Path(td.name); (p/'bench_task/fence_crate').mkdir(parents=True); (p/'bench_task/fence_crate/base').write_text('base')
        subprocess.run(['git','init','-q',str(p)],check=True); subprocess.run(['git','-C',td.name,'add','.'],check=True); subprocess.run(['git','-C',td.name,'-c','user.name=x','-c','user.email=x@y','commit','-qm','init'],check=True); return td,p

    def test_untracked_scope(self):
        td,p=self.repo(); (p/'bench_task/fence_crate/one -> two.txt').write_text('x'); self.assertTrue(all(x.startswith('bench_task/fence_crate/') for x in changed_paths(p))); td.cleanup()
        td,p=self.repo(); (p/'answer.json').write_text('{}'); self.assertTrue(any(not x.startswith('bench_task/fence_crate/') for x in changed_paths(p))); td.cleanup()
        td,p=self.repo(); (p/'bench_task/extra.txt').write_text('x'); self.assertTrue(any(not x.startswith('bench_task/fence_crate/') for x in changed_paths(p))); td.cleanup()

    def test_spaces_and_rename(self):
        with tempfile.TemporaryDirectory() as td:
            p=pathlib.Path(td); subprocess.run(['git','init','-q',str(p)],check=True)
            (p/'bench_task/fence_crate').mkdir(parents=True); (p/'bench_task/fence_crate/one -> two.txt').write_text('x')
            subprocess.run(['git','-C',td,'add','.'],check=True); subprocess.run(['git','-C',td,'-c','user.name=x','-c','user.email=x@y','commit','-qm','init'],check=True)
            (p/'bench_task/fence_crate/one -> two.txt').rename(p/'bench_task/fence_crate/renamed.txt'); subprocess.run(['git','-C',td,'add','-A'],check=True)
            paths=changed_paths(p); self.assertIn('bench_task/fence_crate/renamed.txt',paths); self.assertIn('bench_task/fence_crate/one -> two.txt',paths)

if __name__=='__main__': unittest.main()
