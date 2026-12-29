import argparse,json,platform,sys,zipfile
from pathlib import Path
def main():
 ap=argparse.ArgumentParser(); ap.add_argument('wheel',type=Path); ap.add_argument('--report',type=Path); a=ap.parse_args(); names=zipfile.ZipFile(a.wheel).namelist(); bins=[n for n in names if n.lower().endswith(('.pyd','.so','.dylib','.dll'))]
 if not any('_pyv8c' in n for n in bins): raise SystemExit('missing native extension')
 if 'cp311-abi3' not in a.wheel.name: raise SystemExit('wheel is not cp311-abi3')
 result={'platform':platform.platform(),'machine':platform.machine(),'python':sys.version,'wheel':str(a.wheel),'binaries':bins,'passed':True}; print(json.dumps(result,indent=2)); a.report and (a.report.parent.mkdir(parents=True,exist_ok=True),a.report.write_text(json.dumps(result,indent=2)+chr(10),encoding='utf8'))
if __name__=='__main__': main()
