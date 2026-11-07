"""Build a reviewed, three-field native ETH request for the policy engine."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from eth_utils import is_checksum_address

ROOT=Path(__file__).resolve().parent
ADDRESS=r'(?<![0-9A-Za-z])0x[0-9a-fA-F]{40}(?![0-9A-Za-z])'
NUMBER=r'(?:0|[1-9][0-9]{0,59})(?:\.[0-9]{1,18})?'
DIRECT=re.compile(fr'(?:please )?(?:send|pay|transfer|prepare)\s+({NUMBER})\s+ETH\s+to\s+({ADDRESS})[.!]?',re.I|re.ASCII)
def require(ok,msg):
    if not ok:raise ValueError(msg)
def addr(s):
    require(re.fullmatch(ADDRESS,s) and (s[2:]==s[2:].lower() or is_checksum_address(s)), 'Enter a full Ethereum address with valid casing/checksum.')
    return s
def quantity(s):
    require(re.fullmatch(NUMBER,s),'Enter an ETH decimal with at most 18 fractional digits.')
    whole,_,frac=s.partition('.')
    units=int(whole)*10**18+int(frac.ljust(18,'0'))
    require(0<units<2**256,'Amount outside the native transfer range.')
    return s
def safe(text):
    require(not re.search(r'(?i)(private[ _-]?key|seed phrase|mnemonic|recovery phrase|(?<![a-f0-9])[a-f0-9]{64}(?![a-f0-9]))',text),'Possible secret or transaction hash. Remove it and retry.')
import roles
from decimal import Decimal
def constraints(prompt,attached):
    require(0 < len(prompt) <= 8000, 'Use a payment instruction of at most 8000 characters.')
    safe(prompt)
    if re.search(r'(?i)(recipient_|amount_)',prompt):raise ValueError('Reserved reference in input.')
    ads,vals=candidates(prompt)
    require(len(ads)<=1 and len(vals)<=1,'Clarify multiple recipients or amounts.')
    dest=addr(ads[0]) if ads else None
    qty=quantity(vals[0]) if vals else None
    require(attached or (dest and qty),'Supply a recipient and ETH amount.')
    masked=re.sub(ADDRESS, 'recipient_1', prompt) if dest else prompt
    if qty:masked=re.sub(re.escape(qty)+r'\s+ETH\b','amount_1 ETH',masked,flags=re.I)
    roles.plan(masked,attached)
    return dest,qty
def candidates(text):
    safe(text)
    addresses=re.findall(ADDRESS,text)
    amounts=re.findall(fr'(?<![\w.+-])({NUMBER})\s*(?:,\s*)?ETH\b',text,re.I)
    return addresses,amounts
def prepare(payer,prompt='',name='',raw=b''):
    payer=addr(payer.strip())
    dest,qty=constraints(prompt.strip() or ('Prepare this invoice' if name else ''),bool(name))
    pinned_dest,pinned_qty=dest,qty
    if not name:

        return {'payer':payer,'payee':dest,'amount':qty,'source':'User message','evidence':prompt,'hash':hashlib.sha256(prompt.encode()).hexdigest(),'warnings':[]}
    require(0<len(raw)<=2_000_000,'File must be between 1 byte and 2 MB.')
    ext=Path(name).suffix.lower()[1:];warnings=[]
    if ext in ('pdf','png','jpg','jpeg'):
        with tempfile.TemporaryDirectory() as tmp:
            env={'HOME':tmp,'TMPDIR':tmp,'OPENBLAS_NUM_THREADS':'1','OMP_NUM_THREADS':'1','PYTHONDONTWRITEBYTECODE':'1','PATH':os.defpath}
            r=subprocess.run([sys.executable,'-I',str(ROOT/'reader.py'),ext],input=raw,capture_output=True,timeout=90,cwd=tmp,env=env)
        require(r.returncode==0,'Parser stopped. Check Linux sandbox support, file size and the five-page limit.')
        pages=json.loads(r.stdout)
    else:
        require(ext in ('txt','csv'),'Supported files: PDF, PNG, JPG, TXT, CSV.')
        pages=[{'text':raw.decode('utf-8-sig'),'ocr':[]}]
    evidence=[];adds=[];nums=[];model_pages=[]
    for i,p in enumerate(pages,1):
        native=p['text'].strip();visible='\n'.join(row['text'] for row in p['ocr'])
        safe(native);safe(visible)
        if ext in ('pdf','png','jpg','jpeg'):
            if not native:warnings.append(f'Page {i} uses OCR. Verify every address character and digit against the original.')
            elif candidates(native)!=candidates(visible):warnings.append(f'Page {i} text layer and OCR differ. Verify the complete payment against the original.')
        text=native or visible
        require(text.strip(),f'Page {i} is unreadable.')
        a,n=candidates(text);adds.extend(a);nums.extend(n)
        require(not re.search(r'(?i)(recipient_|amount_)',text),'Source contains reserved placeholder syntax.')
        derivative=re.sub(ADDRESS,'recipient_1',text)
        derivative=re.sub(fr'(?<![\w.+-])({NUMBER})\s*(?:,\s*)?ETH\b','amount_1 ETH',derivative,flags=re.I)
        vocabulary=set('recipient_1 amount_1 eth invoice payee recipient address payment amount due balance subtotal total paid unpaid previous former refund refunded discount tax outstanding payable to from sender payer fee credit debit'.split())
        model_pages.append('\n'.join(' '.join(w for w in re.findall(r'\w+',line.lower()) if w in vocabulary) for line in derivative.splitlines()))
        evidence.append(f'Page {i}\n{text}'+(f'\nRendered OCR\n{visible}' if native and visible else ''))
    if not adds or not nums:
        if not pinned_dest and not pinned_qty and ext in ('pdf','png','jpg','jpeg') and len(pages)==1 and not pages[0]['text'].strip() and len(adds)<=1 and len(nums)<=1:
            return {'payer':payer,'payee':addr(adds[0]) if adds else '', 'amount':quantity(nums[0]) if nums else '', 'source':'Scan requiring manual transcription','evidence':'\n'.join(evidence),'hash':hashlib.sha256(raw).hexdigest(),'warnings':warnings+['OCR could not read all fields. Enter the verified full address and amount in the correction form, then review the new draft.'],'correction':True}
    require(len(adds)==len(nums)==1,'Expected one destination and one explicit ETH amount. Check OCR, conflicting fields or multiple rows. No payment exported.')
    require(not pinned_dest or pinned_dest.lower()==adds[0].lower(),'Invoice destination conflicts with user instruction.')
    require(not pinned_qty or Decimal(pinned_qty)==Decimal(nums[0]),'Invoice amount conflicts with user instruction.')
    roles.extract('\n'.join(model_pages))
    return {'payer':payer,'payee':addr(adds[0]),'amount':quantity(nums[0]),'source':ext.upper()+' document (untrusted)','evidence':'\n'.join(evidence),'hash':hashlib.sha256(raw).hexdigest(),'warnings':warnings}
def correct(draft,dest,qty):
    require(draft.get('correction'),'Correction unavailable.')
    return dict(draft,payee=addr(dest.strip()),amount=quantity(qty.strip()),correction=False,source='User transcription of scanned evidence',warnings=['Review the manually entered payment against the original.'])
def bind(draft,verified,qty):
    require(not draft.get('correction'),'Complete the correction and review it first.')
    require(addr(verified.strip()).lower()==draft['payee'].lower() and qty.strip()==draft['amount'],'Reviewed address or amount differs. Please check the source.')
    import sqlite3,uuid
    folder=Path(os.environ.get('PAYMENT_STATE_DIR',str(Path.home()/'.ethereum_llm')))
    folder.mkdir(mode=0o700,parents=True,exist_ok=True)
    with sqlite3.connect(folder/'bindings.sqlite3') as db:
        db.execute('CREATE TABLE IF NOT EXISTS bindings(id TEXT PRIMARY KEY, artifact TEXT, payer TEXT, recipient TEXT, amount TEXT, trust TEXT)')
        db.execute('INSERT INTO bindings VALUES(?,?,?,?,?,?)',(str(uuid.uuid4()),draft['hash'],draft['payer'],draft['payee'],draft['amount'],'user_confirmed'))
    return {'payerAddress':draft['payer'],'payeeAddress':draft['payee'],'amount':draft['amount']}
