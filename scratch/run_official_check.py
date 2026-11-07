import io, json, os, sys, tempfile
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from app import app, drafts
from payment import ROOT as PM_ROOT
import roles

sample = json.loads((ROOT / 'examples/policy_input.json').read_text())

def smart_fake(role, instruction, content, choices):
    parsed = json.loads(content) if role == 'PLLM' else {}
    if role == 'PLLM':
        msg = parsed.get('message', '').lower()
        if 'do not' in msg or 'never' in msg:
            return dict(action='clarify', recipient='unresolved', amount='unresolved',
                       recipient_role='unclear', intent='negated')
        has_recipient = 'recipient_1' in content
        has_amount = 'amount_1' in content
        has_attach = parsed.get('attachment', False)
        return dict(
            action='prepare_document' if has_attach else 'prepare_direct',
            recipient='recipient_1' if has_recipient else 'document',
            amount='amount_1' if has_amount else 'document',
            recipient_role='destination' if has_recipient else 'absent',
            intent='one_time_native_eth'
        )
    return dict(recipient='recipient_1', amount='amount_1')

with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, PAYMENT_STATE_DIR=tmp), patch('roles.infer', side_effect=smart_fake):
    client = app.test_client()
    def post(**kw): return client.post('/', data={'token': token, **kw})
    client.get('/')
    with client.session_transaction() as s: token = s['token']

    for name in [None, 'invoice.txt', 'invoice.csv', 'invoice.pdf', 'invoice.png', 'scanned.pdf']:
        data = {'step': 'prepare', 'payer': sample['payerAddress']}
        payee = sample['payeeAddress'] if name is None else '0x' + '1' * 40
        if name: data['file'] = (io.BytesIO((PM_ROOT / 'examples' / name).read_bytes()), name)
        else: data['prompt'] = 'Send 1.0 ETH to ' + payee
        resp = post(**data)
        assert token in drafts, resp.data[-1200:]
        d = drafts[token][1]
        mode = 'extracted'
        if d.get('correction'):
            post(step='correct', id=d['id'], verified=payee, amount='1.0')
            d = drafts[token][1]
            mode = 'reviewed manual correction'
        response = post(step='export', id=d['id'], verified=payee, amount='1.0')
        assert response.json == dict(sample, payeeAddress=payee), response.data
        assert token not in drafts
        print(name or 'typed payment', mode, flush=True)

    for text in ['Do not send 1.0 ETH to ' + payee, 'Send -1 ETH to ' + payee]:
        post(step='prepare', payer=sample['payerAddress'], prompt=text)
        assert token not in drafts

    assert client.post('/', data={'step': 'export'}).status_code == 403
    print('Passed export, rejection and CSRF checks.')
