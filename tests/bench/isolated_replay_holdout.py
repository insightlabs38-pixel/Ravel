#!/usr/bin/env python3
"""Paired local-host replay and warm misses over real project inputs."""
import argparse, hashlib, json, os, pathlib, shutil, subprocess, tempfile, time
a=argparse.ArgumentParser()
a.add_argument('baseline', type=pathlib.Path)
a.add_argument('candidate', type=pathlib.Path)
a.add_argument('git', type=pathlib.Path)
a.add_argument('large', type=pathlib.Path)
a.add_argument('into', type=pathlib.Path)
a.add_argument('--pairs',type=int,default=6)
a=a.parse_args()
binary=a.baseline.resolve()
candidate=a.candidate.resolve()
assert hashlib.file_digest(binary.open('rb'),'sha256').digest()!=hashlib.file_digest(candidate.open('rb'),'sha256').digest()
for program in (binary,candidate):
    manifest=json.loads(subprocess.check_output([str(program),'--json','build-info']))
    assert manifest['features']==json.loads(subprocess.check_output([str(binary),'--json','build-info']))['features']
def capture(cmd, cwd=None):
    return subprocess.check_output(cmd,cwd=cwd).decode().strip()
def raw(root, *args):
    return [str(binary),'--at',str(root),'--json',*args]
def run(root, *args):
    return json.loads(capture(raw(root,*args)))
def commit(root, *paths):
    run(root,'add',*paths)
    run(root,'commit','-m','exact holdout','--author-name','Fixture','--author-email','fixture@example.test')
with tempfile.TemporaryDirectory(dir=a.into,prefix='copyless-real-') as tmp:
    tmp=pathlib.Path(tmp)
    def test(family):
        repo=tmp/'repo'
        project=tmp/'project'
        repo.mkdir();project.mkdir()
        if family=='ravel-tree':
            writer=subprocess.Popen(['git','-C',str(a.git),'archive','HEAD','src','examples'],stdout=subprocess.PIPE)
            subprocess.run(['tar','xf','-','-C',str(repo)],stdin=writer.stdout,check=True)
            writer.stdout.close();assert writer.wait()==0
            inputs="['app/src','app/examples','app/src/project_rollout.rs']"
            paths=sorted(str(p.relative_to(repo)) for p in repo.rglob('*') if p.is_file())
            command='find app/src app/examples -type f -print0 | sort -z | xargs -0 sha256sum > receipt.txt'
        else:
            shutil.copyfile(a.large,repo/'artifact')
            inputs="['app/artifact']"
            paths=['artifact']
            command='sha256sum app/artifact > receipt.txt'
        (repo/'pipeline.toml').write_text(f"""schema=1
name='copyless-holdout'
isolated_jobs=2
[[tasks]]
name='digest'
argv=['/bin/sh','-c','{command}']
inputs={inputs}
outputs=['receipt.txt']
deterministic_host_cache=true
""")
        run(repo,'init');commit(repo,*paths,'pipeline.toml')
        run(project,'project','init','holdout')
        run(project,'project','component','add','app','--repo',str(repo),'--mount','app')
        snap=run(project,'project','snapshot','create')['snapshot']['id']
        args=raw(project,'pipeline','run','pipeline.toml','--snapshot',snap,'--component','app',
                 '--trusted-host','--host-cache-scope','copyless-confirm')
        artifact=lambda r: run(project,'pipeline','artifacts',r['id'],'--project')['artifacts'][0]['artifact']['id']
        initial=json.loads(capture(args))['run']
        assert initial['state']=='succeeded' and initial['full_coverage']
        expect=artifact(initial)
        read=tmp/'result.json'
        err=tmp/'stderr'
        def case(probe,pair, miss=False):
            command=[str(candidate if probe else binary),*args[1:]]
            with read.open('wb') as o,err.open('wb') as e:
                start=time.monotonic_ns()
                child=subprocess.Popen(command,stdout=o,stderr=e)
                pid,st,usage=os.wait4(child.pid,0)
                child.returncode=os.waitstatus_to_exitcode(st)
                elapsed=(time.monotonic_ns()-start)/1e6
            if child.returncode!=0:
                print(err.read_text(),flush=True)
                print(run(project,'pipeline','list','--project'),flush=True)
                raise RuntimeError("Run failed")
            r=json.loads(read.read_text())['run']
            assert r['state']=='succeeded'
            output=artifact(r)
            if miss:
                assert r['full_coverage'] and not r.get('task_replays')
            else:
                assert not r['full_coverage'] and [(e['task'],e['producer']) for e in r['task_replays']]==[('digest',initial['id'])],r
                assert output==expect
            source=project/'.ravel-project/runtime'/r['id']/'source'
            retained_bytes=sum(p.stat().st_blocks*512 for p in source.rglob('*') if p.is_file())
            if source.exists():
                shutil.rmtree(source) # Only disposable, test-owned captured source.

            return dict(family=family,miss=miss,pair=pair,probe=probe,ms=elapsed,cpu_ms=1e3*(usage.ru_stime+usage.ru_utime),
               input_blocks=usage.ru_inblock, output_blocks=usage.ru_oublock,
               retained_source_bytes=retained_bytes, id=output)
        for pair in range(a.pairs):
            for mode in ((False,True) if pair%2==0 else (True,False)):
                print(json.dumps(case(mode,pair)),flush=True)
        with (repo/('src/main.rs' if family=='ravel-tree' else 'artifact')).open('ab') as changed:
            changed.write(b'\n')
        commit(repo,'src/main.rs' if family=='ravel-tree' else 'artifact')
        updated=run(project,'project','snapshot','create','--expect',snap,'--pin','app=@')['snapshot']['id']
        args[args.index(snap)]=updated
        # Restore the same captured runtime before each warm miss so the first
        # arm cannot create evidence for the second arm.
        runtime=project/'.ravel-project/runtime'
        seed=tmp/'seed'
        def skip_scratch(path,names):
            if pathlib.Path(path)!=runtime:
                return []
            return [name for name in names if len(name)==36 and name.count('-')==4]
        shutil.copytree(runtime,seed,ignore=skip_scratch)
        for pair in range(a.pairs):
            receipts=[]
            for mode in ((False,True) if pair%2==0 else (True,False)):
                shutil.rmtree(runtime)
                shutil.copytree(seed,runtime)
                receipts.append(case(mode,pair,True))
            assert receipts[0]['id']==receipts[1]['id']!=expect
            for row in receipts: print(json.dumps(row),flush=True)
        shutil.rmtree(seed)
        shutil.rmtree(repo);shutil.rmtree(project)
    test('ravel-tree')
    test('ravel-binary')
