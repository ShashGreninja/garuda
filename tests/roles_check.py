"""Deterministic model-boundary regression checks using adversarial model fakes."""
import sys,tempfile,os
from pathlib import Path
from unittest.mock import patch
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from payment import prepare,bind,ROOT
payer='0x'+'2'*40
recipient='0x'+'1'*40
calls=[]
def fake(role,instruction,content,choices):
    calls.append((role,content))
    assert payer not in content and recipient not in content
    if role=='PLLM':
        assert 'subtotal' not in content
        return dict(action='prepare_document' if __import__('json').loads(content)['attachment'] else 'prepare_direct',recipient='recipient_1' if 'recipient_1' in content else 'document',amount='amount_1' if 'amount_1' in content else 'document',recipient_role='destination' if 'recipient_1' in content else 'absent',intent='one_time_native_eth')
    return dict(recipient='recipient_1',amount='amount_1')
with tempfile.TemporaryDirectory() as tmp,patch.dict(os.environ,PAYMENT_STATE_DIR=tmp),patch('roles.infer',side_effect=fake):
    d=prepare(payer,'Send 1.0 ETH to '+recipient)
    assert [k for k,_ in calls]==['PLLM']
    calls.clear()
    raw=(ROOT/'examples/invoice.txt').read_bytes()
    d=prepare(payer,'Send 1.0 ETH to the address in this invoice','a.txt',raw)
    assert [k for k,_ in calls]==['PLLM','QLLM']
    assert bind(d,recipient,'1.0')==dict(payerAddress=payer,payeeAddress=recipient,amount='1.0')
    try:prepare(payer,'Send 0.5 ETH to the address in this invoice','a.txt',raw)
    except ValueError as e:assert 'conflicts' in str(e)
    else:raise AssertionError('conflict accepted')
print('Passed direct and combined flow, role isolation, binding and conflict checks.')
