import argparse,json
from pathlib import Path
from payment import prepare,bind,correct
def main():
    p=argparse.ArgumentParser()
    p.add_argument('--payer',required=True);g=p
    g.add_argument('--prompt');g.add_argument('--file',type=Path)
    p.add_argument('--out',type=Path,default=Path('policy_input.json'))
    a=p.parse_args()
    raw=b''
    if a.file:
        with a.file.open('rb') as f:raw=f.read(2_000_001)
    d=prepare(a.payer,a.prompt or '',a.file.name if a.file else '',raw)
    print('Source:',ascii(d['evidence']),'\nPayer:',d['payer'],'\nPayee:',d['payee'],'\nETH:',d['amount'])
    for w in d['warnings']:print(w)
    if d.get("correction"):
        d=correct(d,input("Transcribe verified destination: "),input("Transcribe ETH amount: "))
        print("Corrected payee:",d["payee"],"Amount:",d["amount"])
    payload=bind(d,input('Verified destination: '),input('Verified ETH amount: '))
    with a.out.open('x') as f:json.dump(payload,f,indent=2);f.write('\n')
    print('Saved',a.out)
if __name__=='__main__':
    try:main()
    except (ValueError,OSError,EOFError) as e:raise SystemExit(str(e))
