#!/usr/bin/env python3
"""Publish a verified rootfs and its manifest to the Cloudflare Hub."""
import argparse, hashlib, json, pathlib, subprocess, tempfile, time, re
p=argparse.ArgumentParser()
p.add_argument("manifest",type=pathlib.Path)
p.add_argument("archive",type=pathlib.Path)
a=p.parse_args()
repo="Reaccionador2Jeje/NELRoot"
base="https://nelroot-hub.cristopheriguaran-7.workers.dev"
def run(*args):
    subprocess.run(args,check=True)
def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f,"sha256").hexdigest()
m=json.loads(a.manifest.read_text())
i=m["image"]; root=i["rootfs"]; d=sha(a.archive)
if m["schema_version"]!=1 or root["format"]!="tar.gz" or d!=root["sha256"] or a.archive.stat().st_size!=root["size_bytes"] or not 0<root["size_bytes"]<=512*1024*1024:
    raise SystemExit("Invalid manifest or archive")
tag="hub-"+d
asset=d+".tar.gz"
with tempfile.TemporaryDirectory() as tmp:
    t=pathlib.Path(tmp)
    if subprocess.run(["gh","release","view",tag,"--repo",repo],stdout=subprocess.DEVNULL).returncode:
        run("gh","release","create",tag,"--repo",repo,"--title",tag,"--notes","NELRoot verified root filesystem")
    import shutil
    shutil.copyfile(a.archive,t/asset)
    run("gh","release","upload",tag,str(t/asset),"--repo",repo,"--clobber")
    url=f"https://github.com/{repo}/releases/download/{tag}/{asset}"
    root["download_url"]=base+"/v1/artifacts/"+d
    raw=json.dumps(m,indent=2).encode()+b"\n"
    md=hashlib.sha256(raw).hexdigest()
    (t/"manifest.json").write_bytes(raw)
    def put(key,path):
        run("npx","wrangler","kv","key","put",key,"--binding","HUB","--path",str(path),"--remote")
    (t/"url").write_text(url)
    put("artifact:"+d,t/"url")
    put("manifest:"+md,t/"manifest.json")
    import urllib.request
    c=json.loads(subprocess.check_output(["npx","wrangler","kv","key","get","catalog","--binding","HUB","--remote","--text"],text=True))
    entry={k:i[k] for k in ("id","name","version","distribution","architecture","description","tags")}
    entry.update(manifest_sha256=md,manifest_url=base+"/v1/manifests/"+md)
    c["images"]=[x for x in c["images"] if (x["id"],x["architecture"])!=(i["id"],i["architecture"])]+[entry]
    c["generated_at"]="unix:"+str(int(time.time()))
    (t/"catalog.json").write_text(json.dumps(c,indent=2))
    put("catalog",t/"catalog.json")
    print("Published",i["id"],i["architecture"],md)
