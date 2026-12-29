import argparse, hashlib, json, platform
from pathlib import Path
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 ap=argparse.ArgumentParser(); ap.add_argument('sdk',type=Path); ap.add_argument('--version',default='15.4.68'); ap.add_argument('--output',type=Path); a=ap.parse_args(); root=a.sdk.resolve(); out=root/'out'/'pyv8-x64.release'; args=out/'args.gn'; lib=out/'obj'/('v8_monolith.lib' if platform.system()=='Windows' else 'libv8_monolith.a')
 if not args.is_file() or not lib.is_file(): raise SystemExit('incomplete SDK')
 data={'version':a.version,'platform':platform.system().lower(),'machine':platform.machine().lower(),'args_sha256':sha(args),'library_sha256':sha(lib)}; data['cache_key']=hashlib.sha256(json.dumps(data,sort_keys=True).encode()).hexdigest(); text=json.dumps(data,indent=2)+chr(10); print(text,end=''); a.output and (a.output.parent.mkdir(parents=True,exist_ok=True),a.output.write_text(text,encoding='utf8'))
if __name__=='__main__': main()
