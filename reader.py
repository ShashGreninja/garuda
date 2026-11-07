"""Isolated Linux document worker. Raw bytes enter on stdin and stay in memory."""
import ctypes as C
import errno
import json
import os
import resource
import sys

def restrict_worker():
    lib=C.CDLL('libseccomp.so.2')
    lib.seccomp_init.argtypes=[C.c_uint32]
    lib.seccomp_init.restype=C.c_void_p
    lib.seccomp_syscall_resolve_name.argtypes=[C.c_char_p]
    lib.seccomp_rule_add.argtypes=[C.c_void_p,C.c_uint32,C.c_int,C.c_uint]
    lib.seccomp_load.argtypes=[C.c_void_p]
    ctx=lib.seccomp_init(0x7fff0000)
    if not ctx: raise RuntimeError('worker isolation unavailable')
    for name in ('socket','socketpair','connect','ptrace','execve','execveat','io_uring_setup','process_vm_readv','process_vm_writev'):
        num=lib.seccomp_syscall_resolve_name(name.encode())
        if num>=0 and lib.seccomp_rule_add(ctx,0x50000|errno.EPERM,num,0):raise RuntimeError('worker restriction failed')
    if lib.seccomp_load(ctx):raise RuntimeError('worker restriction failed')
    resource.setrlimit(resource.RLIMIT_CPU,(75,76))
    resource.setrlimit(resource.RLIMIT_AS,(8<<30,8<<30))
    resource.setrlimit(resource.RLIMIT_FSIZE,(0,0))

def run():
    restrict_worker()
    import pymupdf as pdf
    import numpy as np
    from rapidocr_onnxruntime import RapidOCR
    raw=sys.stdin.buffer.read(2_000_001)
    if len(raw)>2_000_000:raise ValueError()
    pages=[]
    with pdf.open(stream=raw,filetype=sys.argv[1]) as doc:
        if doc.needs_pass or not 1<=len(doc)<=5:raise ValueError()
        engine=None
        for page in doc:
            rect=page.rect
            if not (0<rect.width<=1800 and 0<rect.height<=2200):raise ValueError()
            native=page.get_text(sort=True)
            if len(native)>20000:raise ValueError()
            scale=min(2.5,2200/max(rect.width,rect.height))
            pix=page.get_pixmap(matrix=pdf.Matrix(scale,scale),colorspace=pdf.csRGB,alpha=False)
            if engine is None:engine=RapidOCR(intra_op_num_threads=1,inter_op_num_threads=1)
            result,_=engine(np.frombuffer(pix.samples,np.uint8).reshape(pix.height,pix.width,3)[:,:,::-1].copy())
            lines=[{'text':r[1],'box':r[0],'confidence':float(r[2])} for r in result or []]
            if sum(len(r['text']) for r in lines)>20000:raise ValueError()
            pages.append({'text':native,'ocr':lines,'width':pix.width,'height':pix.height})
    return pages
if __name__=='__main__':
    try:print(json.dumps(run()))
    except Exception:sys.exit(2)
