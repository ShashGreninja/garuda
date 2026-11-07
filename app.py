import io
import json
import secrets
import time
from flask import Flask,abort,render_template,request,session,send_file
from payment import bind,prepare,correct

app=Flask(__name__)
app.secret_key=secrets.token_bytes(32)
app.config.update(MAX_CONTENT_LENGTH=2_100_000,TRUSTED_HOSTS=['127.0.0.1','localhost'],SESSION_COOKIE_SAMESITE='Strict')
drafts={}
@app.before_request
def guard():
    if request.method=='POST' and (not session.get('token') or not secrets.compare_digest(session['token'],request.form.get('token',''))):abort(403)
@app.after_request
def headers(response):
    response.headers.update({'Cache-Control':'no-store','X-Frame-Options':'DENY','X-Content-Type-Options':'nosniff','Content-Security-Policy':"default-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; form-action 'self'"})
    return response
@app.route('/',methods=['GET','POST'])
def home():
    session.setdefault('token',secrets.token_hex(24))
    now=time.monotonic()
    for key in list(drafts):
        if drafts[key][0]<now:del drafts[key]
    key=session['token'];error=None
    if request.method=='POST':
        try:
            if request.form['step']=='prepare':
                drafts.pop(key,None)
                f=request.files.get('file')
                d=prepare(request.form.get('payer',''),request.form.get('prompt',''),f.filename if f else '',f.read(2_000_001) if f else b'')
                drafts[key]=(now+600,d)
            elif request.form['step']=='correct':
                if key not in drafts or request.form.get('id')!=drafts[key][1]['id']:raise ValueError('Stale draft.')
                d=correct(drafts[key][1],request.form.get('verified',''),request.form.get('amount',''))
                d['id']=secrets.token_hex(16);drafts[key]=(now+600,d)
            else:
                if key not in drafts:raise ValueError('Draft expired. Prepare it again.')
                if request.form.get('id')!=drafts[key][1]['id']:raise ValueError('Stale draft. Review the current draft.')
                result=bind(drafts[key][1],request.form.get('verified',''),request.form.get('amount',''))
                drafts.pop(key)
                return send_file(io.BytesIO((json.dumps(result,indent=2)+'\n').encode()),mimetype='application/json',as_attachment=True,download_name='policy_input.json')
        except (ValueError,OSError,TimeoutError) as exc:
            error=str(exc) if type(exc) is ValueError else 'Input or local service unavailable. Check setup.'
        except Exception:error='Processing failed. Check the file and worker setup.'
    d=drafts.get(key,(None,None))[1]
    if d:d.setdefault('id',secrets.token_hex(16))
    return render_template('page.html',d=d,error=error)
if __name__=='__main__':app.run(host='127.0.0.1',port=8765,threaded=False,debug=False)
