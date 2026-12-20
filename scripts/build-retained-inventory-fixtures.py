#!/usr/bin/env python3
"""Build two real same-root checkpoint layouts and one small control."""
import json
import subprocess
from pathlib import Path
import shutil
import sys

binary, app_source, library_source = (Path(x).resolve(strict=True) for x in sys.argv[1:4])
app_git, library_git = sys.argv[4:6]
dest = Path(sys.argv[6]).resolve()
dest.mkdir()
def run(*argv):
    return subprocess.check_output([str(x) for x in argv], text=True)
def ravel(root,*args):
    return json.loads(run(binary,"--json","--at",root,*args))
def pool_at(root):
    pool=root/"pool"
    ravel(root,"pool","init",pool)
    return pool

main = dest/"mixed"; main.mkdir()
pool = pool_at(main)
sources=[]
for name,source,oid in (("ravel",app_source,app_git),("qoi",library_source,library_git)):
    translated=main/(name+"-import")
    bank=main/(name+"-bank")
    member=main/name
    member.mkdir()
    imported=ravel(main,"git","import",source,"--from-commit",oid,"--preserve-signed","--into",translated)
    tip=ravel(translated,"show","@")["id"]
    ravel(translated,"remote","init",bank)
    ravel(translated,"remote","push",bank)
    ravel(member,"init","--pool",pool)
    ravel(member,"remote","fetch",bank,"--into","retained","--expect-head",tip)
    assert ravel(member,"show","branch:retained")["id"] == tip
    sources.append({"source":name,"git":oid,"tip":tip,"translation":imported["import"]})
    # These two trees were created only by this fixture within its new root.
    shutil.rmtree(translated)
    shutil.rmtree(bank)
root_id=ravel(main,"pool","audit",pool,"--deep","--freeze-roots")["audit"]["frozen_root_capture"]["root_set"]
receipts={}
for name,flags in (("loose", []),("packed",["--packed"])):
    image=dest/name
    build=ravel(main,"pool","checkpoint",pool,"--expect-root-set",root_id,"--into",image,*flags)["checkpoint"]
    assert build == ravel(main,"pool","verify-checkpoint",image)["checkpoint"]
    receipts[name]=build
assert receipts["loose"]["objects"] == receipts["packed"]["objects"]
assert receipts["loose"]["payload_bytes"] == receipts["packed"]["payload_bytes"]
shutil.rmtree(main)

simple=dest/"small"; simple.mkdir()
pool=pool_at(simple)
member=simple/"member"; member.mkdir()
ravel(member,"init","--pool",pool)
(member/"data").write_bytes(b"small verified checkpoint")
ravel(member,"add","data")
ravel(member,"commit","-m","Control","--author-name","Fixture","--author-email","fixture@example.test")
root_id=ravel(simple,"pool","audit",pool,"--deep","--freeze-roots")["audit"]["frozen_root_capture"]["root_set"]
image=dest/"control"
receipts["control"]=ravel(simple,"pool","checkpoint",pool,"--expect-root-set",root_id,"--into",image)["checkpoint"]
assert receipts["control"] == ravel(simple,"pool","verify-checkpoint",image)["checkpoint"]
shutil.rmtree(simple)
print(json.dumps({"sources":sources,"images":receipts},sort_keys=True))
