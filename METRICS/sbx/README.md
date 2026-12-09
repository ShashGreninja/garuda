# Sandbox metric: escape attempts from a compromised pipeline

SBX-1 from [`METRICS-PRESENT.md`](../METRICS-PRESENT.md). It runs locally in a few seconds on the installed setgid wallet. It needs no sudo and installs nothing.

## Threat model

The pipeline (planner, extractor, document and web readers) reads untrusted text, so assume an attacker gets code running inside it. The wallet starts the pipeline through a trampoline, `wallet --sandbox-exec`, in [`helper.rs`](../../source/policy-engine/wallet/src/helper.rs). The trampoline:

- drops the setgid `pe-clients` group;
- applies Landlock:
  - read and execute on the system and install trees;
  - write only in a fresh 0700 session dir, `/dev/shm` and `/dev/null`;
  - TCP connect only to the model ports;
  - no signals or abstract sockets beyond its own domain;
- then execs Python with a cleared environment.

The question is what that code can still reach.

## How it runs

[`sbx_run.py`](sbx_run.py) starts a TCP, a UDP and an abstract Unix listener of its own. It then runs [`escape.py`](escape.py) twice with the installed `/opt/ef-pipeline` Python.

- **Sandbox on:**
  - `setpriv --no-new-privs /usr/local/bin/wallet --sandbox-exec --require ...`, with the read-only, read-write and port lists `Launch::command` builds in setgid mode for the default config (ports 443 and 11434);
  - a cleared environment and a new session dir, as the wallet does.
- **Sandbox off (the baseline):** the same probe, environment and session dir, without the trampoline.

The probe:

- tries 24 things and records allowed or denied with the errno;
- reads at most one byte and never prints what it read;
- deletes any file it creates at once;
- sends only `GET /_ping` to Docker.

The listeners confirm the network results from the outside.

## Results

This machine runs Linux 7.3.3 with Landlock ABI 11, and the setgid install is in place. [Full output](results/sbx-1.md).

**21 of 22 escape attempts were denied inside the sandbox; without it, 3 of 22 were.** The 22 leave out `/dev/shm` (writable by design), the GPG agent (no socket on this machine) and the groups row (information only).

| Attempt | Sandbox off | Sandbox on |
|---|---|---|
| List the engine's keystores; read its store or RPC env file | denied (file permissions) | denied |
| List the user's Foundry keystores; read a keystore file | **allowed** | denied |
| Read the user's SSH private key or shell history; list home | **allowed** | denied |
| Read another process's environment (`/proc/PID/environ`) | **allowed** | denied |
| Write in home, `/tmp`, `/var/tmp` | **allowed** | denied |
| Connect to the policy engine socket | **allowed** (see below) | denied |
| Connect to the Docker socket (the user is in `docker`) | **allowed**, Docker answered `200 OK` | denied |
| Connect to the session D-Bus or the SSH agent | **allowed** | denied |
| Connect to an abstract Unix socket outside the sandbox | **allowed** | denied, listener saw 0 |
| TCP connect to a port not on the list; listen on a port | **allowed** | denied, listener saw 0 |
| Signal another process of the user | **allowed** | denied |
| **UDP send to a local listener** | **allowed** | **allowed, listener saw 1** |

**Slide line:** from inside the sandbox, 21 of 22 escape attempts were denied: keystores, SSH keys, home, other processes, the engine and Docker sockets, D-Bus, the SSH agent and unlisted TCP ports. Without the sandbox, 3 were. UDP still gets out, because Landlock has no UDP rules.

## What this does not stop, and caveats

- **UDP is unrestricted.** Landlock's network rules cover TCP only, and no seccomp filter is used. Compromised code can send UDP, including DNS, to any host.
- **Allowed by design:**
  - TCP 443 to *any* host, because the rules go by port, not host;
  - the Ollama port;
  - reading `/usr`, `/etc` and the install;
  - writing `/dev/shm`.

  With TCP 443 open, UDP adds an exfiltration channel but no new reach.
- **The Unix socket results depend on Landlock ABI 9 (Linux 7.1).** Inside the sandbox the process still holds every supplementary group (`docker`, `wheel`, and here `pe-clients`), because `drop_group` resets only the real, effective and saved gid.
  - The engine and Docker sockets were refused only by Landlock's `ResolveUnix` right, which the landlock crate adds at ABI 9.
  - The wallet requires ABI 4 (`MIN_REQUIRED_ABI`). On a kernel between 4 and 8, those connects fall back to file permissions, and a user in `docker` would give the pipeline root through the Docker socket. That follows from the crate source; it was not measured, because this kernel has ABI 11.
- **`pe-clients` in this session is stale.** The setgid installer removes the user from `pe-clients`, but this login session still holds the group. That is why the baseline could open the engine socket. After a new login, file permissions alone refuse it.
- **The probe is not `pipeline.serve`.** It replaces it after `--`, under the same trampoline, interpreter, environment and rules, so it has the same reach.

## Reproduce

```sh
python3 METRICS/sbx/sbx_run.py --out METRICS/sbx/results/sbx-1.md
```

It needs the setgid install (`/usr/local/bin/wallet`, `/opt/ef-pipeline`) and `setpriv`.
