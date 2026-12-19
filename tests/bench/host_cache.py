import json, pathlib, shutil, statistics, subprocess, tempfile, time, sys
binary = sys.argv[1]
with tempfile.TemporaryDirectory(prefix='ravel-cache-measure.') as tmp:
    p = pathlib.Path(tmp)
    def invoke(*args):
        return json.loads(subprocess.check_output([binary,'--at',tmp,'--json',*args]))
    invoke('init')
    with (p/'data').open('w') as f:
        for i in range(200000):
            f.write(f'{(i*2654435761)&0xffffffff:08x}-{i:08x}\n')
    executable = shutil.which('sort')
    (p/'pipeline.toml').write_text(f"""schema=1
name='cachebench'
[[tasks]]
name='sort'
argv=[{json.dumps(executable)},'-o','out','data']
inputs=['data']
outputs=['out']
environment={{LC_ALL='C'}}
deterministic_host_cache=true
""")
    invoke('add','pipeline.toml','data')
    invoke('commit','-m','fixture','--author-name','Fixture','--author-email','fixture@example.test')
    def run(hot):
        flags = ('--host-cache-scope','local-sort-v1') if hot else ()
        return invoke('pipeline','run','pipeline.toml','--trusted-host',*flags)['run']
    producer = run(True)
    assert producer['full_coverage']
    bins = [[],[]]
    artifact_replies = []
    for i in range(8):
        for hot in [bool(i%2), not bool(i%2)]:
            start = time.perf_counter_ns()
            result = run(hot)
            bins[hot].append((time.perf_counter_ns()-start)/1e6)
            assert result['full_coverage'] != hot
            if hot:
                assert result['cache_of'] == producer['id']
            artifact_replies.append(invoke('pipeline','artifacts',result['id']))
    ids = [row['artifacts'][0]['artifact']['id'] for row in artifact_replies]
    assert len(set(ids)) == 1
    print(json.dumps({'rows':200000,'bytes':(p/'data').stat().st_size,'cold_ms':bins[0],'hit_ms':bins[1],
          'cold_median_ms':statistics.median(bins[0]),'hit_median_ms':statistics.median(bins[1]),'artifact':ids[0]}))
