import io,json,sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from app import app,drafts
from payment import ROOT
sample=json.loads((ROOT/'examples/policy_input.json').read_text())
client=app.test_client()
def post(**kw):return client.post('/',data={'token':token,**kw})
client.get('/')
with client.session_transaction() as s: token=s['token']
for name in [None,'invoice.txt','invoice.csv','invoice.pdf','invoice.png','scanned.pdf']:
    data={'step':'prepare','payer':sample['payerAddress']}
    payee=sample['payeeAddress'] if name is None else '0x'+'1'*40
    if name:data['file']=(io.BytesIO((ROOT/'examples'/name).read_bytes()),name)
    else:data['prompt']='Send 1.0 ETH to '+payee
    resp=post(**data)
    assert token in drafts,resp.data[-1200:]
    d=drafts[token][1]
    mode='extracted'
    if d.get('correction'):
        post(step='correct',id=d['id'],verified=payee,amount='1.0');d=drafts[token][1];mode='reviewed manual correction'
    response=post(step='export',id=d['id'],verified=payee,amount='1.0')
    assert response.json==dict(sample,payeeAddress=payee),response.data
    assert token not in drafts
    print(name or 'typed payment',mode,flush=True)
for text in ['Do not send 1.0 ETH to '+payee,'Send -1 ETH to '+payee]:
    post(step='prepare',payer=sample['payerAddress'],prompt=text);assert token not in drafts
assert client.post('/',data={'step':'export'}).status_code==403
print('Passed export, rejection and CSRF checks.')
