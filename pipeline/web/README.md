# pipeline/web/

Local review UI. Same `Pipeline` as the CLI; it adds no authority.

```powershell
.\.venv\Scripts\python.exe -m pipeline.web.app --directory examples\directory.json   # http://127.0.0.1:8765
```

| File | What it does |
|---|---|
| `app.py` | Flask app. `/` form (request, wallet, file, URL, **separate pasted-content box**), `/prepare` runs the pipeline, `/approve` checks the binding (address suffixes, total, approval code) and writes files to `out/web/`. Binds to 127.0.0.1 only, rejects other Host headers, CSRF token per session, strict CSP, drafts kept in memory for 10 minutes. |
| `templates/base.html` | layout and styles |
| `templates/index.html` | input form |
| `templates/review.html` | draft review: full addresses, trust labels, source lines, flags, excluded rows, binding inputs, output format, "what the models saw and proposed" |
| `templates/result.html` | clarification / explanation / unsupported / stopped messages |

Single payments download as `policy_input.json`; batches are written to `out/web/<timestamp>-<digest>/`.
