import io, json, os, sys, tempfile
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from payment import prepare, bind, correct
import roles

sample = json.loads((ROOT / 'examples' / 'policy_input.json').read_text())
payer = sample['payerAddress']

def smart_fake(role, instruction, content, choices):
    assert payer not in content
    if role == 'PLLM':
        parsed = json.loads(content)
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
    # QLLM
    return dict(recipient='recipient_1', amount='amount_1')

print("="*70)
print("RUNNING ALL FILE FORMATS THROUGH FULL INTAKE PIPELINE")
print("="*70)

with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, PAYMENT_STATE_DIR=tmp), patch('roles.infer', side_effect=smart_fake):
    for name in [None, 'invoice.txt', 'invoice.csv', 'invoice.pdf', 'invoice.png', 'scanned.pdf']:
        print(f"\n--- Testing: {name or 'typed payment'} ---")
        if name:
            raw = (ROOT / 'examples' / name).read_bytes()
            payee = '0x' + '1' * 40
            d = prepare(payer, 'Prepare this invoice', name, raw)
        else:
            payee = sample['payeeAddress']
            d = prepare(payer, f'Send 1.0 ETH to {payee}')

        mode = 'extracted'
        print(f"  Source: {d['source']}")
        print(f"  Draft payee: {d['payee'] or '[empty for manual transcription]'}")
        print(f"  Draft amount: {d['amount'] or '[empty for manual transcription]'}")
        if d.get('warnings'):
            print(f"  Warnings: {d['warnings']}")

        if d.get('correction'):
            print("  -> Performing manual correction step...")
            d = correct(d, payee, '1.0')
            mode = 'reviewed manual correction'
            print(f"  Corrected payee: {d['payee']}, amount: {d['amount']}")

        # Bind and export
        result = bind(d, payee, '1.0')
        print(f"  -> Bound and exported successfully!")
        print(f"  Result JSON: {json.dumps(result)}")

        # Verification
        assert result['payerAddress'] == payer
        assert result['payeeAddress'].lower() == payee.lower()
        assert result['amount'] == '1.0'
        assert len(result) == 3
        print(f"  [PASS] {name or 'typed payment'} ({mode}) verified exactly matches schema!")

print("\n" + "="*70)
print("ALL FILE FORMATS (TXT, CSV, PDF, PNG, SCANNED.PDF, TYPED) PASSED!")
print("="*70)
