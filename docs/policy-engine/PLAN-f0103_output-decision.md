# Plan: `f0103_output-decision`, Pipeline → Engine Handoff

**Branch:** `f0103_output-decision` · **Status:** design decided (D28, 2026-11-08); implementation not started (I10). The option tables below are kept as the record of what was weighed.

Background: [ARCHITECTURE.md](ARCHITECTURE.md) · [DECISIONS.md](DECISIONS.md) · [INADEQUACIES.md](INADEQUACIES.md) (#1, #9)

## Question

Today the handoff is `policy-engine run <file>`: the pipeline writes a JSON file anywhere (`out/web/`, `output.json`), and a human passes its path to the engine. This branch decides:

1. **Where** a pipeline output lives once it is handed to the engine, so that it (a) cannot be changed by anyone it shouldn't be, and (b) cannot be read or written by everyone.
2. **How** the engine picks it up: polling or an event (interrupt), and whether the engine becomes a background service.
3. If polling, how a half-written file is never read (the "mutex" question).

## Facts that constrain the answer

| # | Fact | Consequence |
|---|---|---|
| F1 | The engine parses the file **once** into memory (`input::load`); the approval screen and `cast send` use only `ResolvedTx`. | Changes to the file *after* the read can't change what is signed. The danger window is between "pipeline finished writing" and "engine read it", plus audit integrity afterwards. |
| F2 | The approval screen and the policy password require stdin, stdout and stderr to be terminals (D15, D22, D24, D7). | A background service has no terminal. A daemon can queue and validate, but approval must still happen in a terminal client, or the approval model changes. |
| F3 | Anything running as the same OS user can edit any file that user owns (INADEQUACIES #1). | File permissions alone can't protect the handoff from a compromised pipeline running as the same user. Real protection needs a **different OS user** (or a kernel-enforced channel). |
| F4 | The pipeline is untrusted (LLM-shaped output). | A lock or mutex the pipeline must honour is a correctness tool, never a security control: an untrusted writer can ignore an advisory lock. |
| F5 | The engine is Unix-only today (`std::os::unix` in `store.rs`); the pipeline was measured on Windows 11. | If the pipeline writes on the Windows side and the engine runs in WSL2 on `/mnt/c`, inotify does not see Windows-side writes (known WSL2 drvfs limitation; verify on our setup). Events then need a polling fallback. |
| F6 | The store already uses an exclusive `try_lock` on a sibling `store.lock` for the whole run, and atomic temp-file-then-rename saves. | The engine side already has the primitives; reuse them. |
| F7 | The pipeline already writes with `open("x")` (exclusive create) and a batch `manifest.json` carrying `approved_digest`. | A content hash is already part of the pipeline's model; the engine can check it. |

## Storage options

| Option | Integrity after handoff | Who can access | Complexity | Notes |
|---|---|---|---|---|
| S1. Any path, passed as an argument (today) | None | Anyone who can read that path | Lowest | Status quo. |
| S2. Engine-owned spool directory, same OS user: `inbox/ → processing/ → done/ \| rejected/`, dir `0700`, files `0600` | Only against other users and accidents | Same user only | Low | Maildir pattern. Engine claims a file by `rename` into `processing/` (atomic) and records its SHA-256 in the ledger. Doesn't stop a same-user attacker (F3). |
| S3. Spool directory owned by a dedicated `policy-engine` OS user; `inbox/` is a write-only drop box for the pipeline's group (e.g. mode `1730`: create, can't list or read others) | Pipeline can't modify a file once the engine has moved it to its private `processing/` | Engine user + pipeline group (write-only) | Medium | Real separation (F3). Needs a system install step (create user, group, dirs). Linux/macOS only. |
| S4. No file: Unix domain socket owned by the engine user, pipeline connects and sends the JSON; engine checks the peer UID (`SO_PEERCRED`) | Data never sits in a shared place; engine stores its own copy | Only allowed peer UIDs | Medium–high | Push model, no partial-read problem at all. Requires the engine to be a daemon (see F2). Windows equivalent: named pipe with an ACL. |
| S5. Shared SQLite queue table (WAL) | Weak: both sides need write access to the DB file | Both users | Medium | Locking is built in, but the pipeline could rewrite queued rows. Rejected unless only the engine writes. |
| S6. Encrypt or HMAC the file with a key the pipeline holds | Detects third-party tampering only | — | Medium | The key lives with the untrusted writer, so it doesn't defend against the pipeline itself. Adds key handling we otherwise avoid. |

Common to every option: the engine records the file's SHA-256, the time it was claimed and its outcome in the ledger, so a later audit can tell what was approved. A replay of the same bytes is rejected by hash.

## Access options

| Option | Latency | Partial read risk | Engine mode | Notes |
|---|---|---|---|---|
| A1. On demand (today): user runs `policy-engine run <file>` | Human | None (written before the user acts) | CLI | Works with F2 as is. |
| A2. On demand from a spool: `policy-engine next` / `inbox` claims the oldest file in `inbox/` | Human | Handled by atomic rename (below) | CLI | Smallest step that gets S2/S3's benefits. |
| A3. Polling daemon: scan `inbox/` every N seconds | N seconds | Handled by atomic rename, or a lock | Background service + terminal client for approval | Works across WSL/Windows (F5). Wastes little at N = 1–2 s. |
| A4. Event daemon: inotify / FSEvents / ReadDirectoryChangesW via the Rust `notify` crate, watching for rename-into-`inbox/` | Immediate | Handled by watching `IN_MOVED_TO` only | Background service + terminal client | Needs a poll fallback for missed events and for F5. |
| A5. Socket push (with S4) | Immediate | None: the message is complete or absent | Background service + terminal client | Strongest, most work. |

## The "mutex" question

A mutex around the file only works if every writer honours it, and the pipeline is untrusted (F4). The standard way to make "never read a half-written file" hold without trusting the writer's locking:

1. **Writer:** write to `inbox/.<id>.tmp` (dot files are ignored by the engine), `fsync`, then `os.replace` / `rename` to `inbox/<id>.json`. Rename within one directory is atomic on POSIX and NTFS, so the engine sees either nothing or the whole file.
2. **Reader claim:** the engine renames `inbox/<id>.json` to `processing/<id>.json`. Only one rename can succeed, so two engine instances can't both claim it. This is the reader-side mutex.
3. **Reader lock:** the engine keeps its existing exclusive `store.lock` for the run, so only one approval runs at a time.
4. **Validation still decides:** a file that is truncated, oversized or malformed fails `input::parse` and moves to `rejected/`. Nothing is sent.

An explicit lock (`flock` / `LockFileEx`, `portalocker` in Python, `File::try_lock` in Rust) is only needed if files are written in place in the watched directory, which the scheme above avoids.

## Other factors

- **Replay and staleness:** a request should carry an id and a creation time so the engine can refuse duplicates and old requests. That changes the output format (`docs/PIPELINE-OUTPUT.md` on `main`) and needs the intent work (I9). Alternative: keep the id and time in a sidecar envelope the engine writes when it claims the file.
- **Batches:** the pipeline writes `pay-NNN.json` plus `manifest.json`. The engine should claim a batch as one directory (rename the folder), and check the manifest's digest against the files.
- **Retention:** how long `done/` and `rejected/` keep files, and whether they hold anything personal (payee names).
- **Size limit:** the engine should refuse inbox files above a small bound (e.g. 4 KiB for `pay`) before parsing.
- **Platform:** decide whether the engine must run natively on Windows. If so, `store.rs`'s Unix-only permissions need a Windows ACL equivalent first.
- **Approval channel for a daemon:** a terminal client (`policy-engine review`) that talks to the daemon, or a desktop notification that opens a terminal. Never a pipeline-controlled UI (the screen must not show LLM text).

## Answers (2026-11-08)

| Question | Answer |
|---|---|
| Same machine? Same OS user? | Same machine, **separate OS user** for the engine |
| Background service? | **No.** On-demand CLI |
| Transport | **Spool directory with atomic rename** |
| Native Windows? | **No.** Linux, macOS or WSL |

So the choice is **S3 + A2** (D28).

## Chosen design

### Layout

| Path | Owner:group | Mode | Who can do what |
|---|---|---|---|
| `/var/lib/policy-engine/` (spool root) | `policy-engine:policy-engine` | `0711` | Others can traverse, not list |
| `inbox/` | `policy-engine:pe-submit` | `1730` | `pe-submit` members can create files, can't list or read other files; sticky bit stops them deleting files they don't own |
| `processing/`, `done/`, `rejected/` | `policy-engine:policy-engine` | `0700` | Engine only |
| `store.json`, `store.lock` | `policy-engine` | `0600` | Engine only (moves out of the human's `~/.config`) |
| Foundry keystores | `policy-engine` | `0700` dir | Engine only, so the pipeline user can't read the encrypted key either |

The pipeline's OS user is in `pe-submit` and nothing else. The human runs the engine as the engine user: `sudo -u policy-engine policy-engine next`. `sudo` keeps the terminal, so F2 holds.

### Pipeline side (writer)

1. Write to `inbox/.<uuid>.tmp` with exclusive create (`open("x")`, already used), `0640`.
2. `fsync` the file.
3. `os.replace` to `inbox/<uuid>.json`. The engine ignores dot files, so it only ever sees complete files.
4. Batches: one file per payment, as today, plus the manifest; the batch is claimed as a unit (see I10).

### Engine side (`policy-engine next`)

1. Take `store.lock` (existing), so one run at a time.
2. Pick the oldest `inbox/*.json` (by mtime, then name). Nothing there: print "inbox empty" and exit 0.
3. Open it with `O_NOFOLLOW`, and refuse unless it is a regular file, `nlink == 1`, owned by a UID in `pe-submit`, and at most 4 KiB.
4. Read the bytes **once**, from that open descriptor. Write the engine's own copy to `processing/<uuid>.json` (engine-owned, `0600`), then unlink the inbox file.
   - **Why copy, not rename:** the pipeline owns the inbox inode and could keep a descriptor open, so a renamed inode could still be written after the claim. The copy is the engine's own file.
5. SHA-256 the bytes. Refuse a hash already in the ledger (replay).
6. Parse from the in-memory bytes (`input::parse`), then the existing flow. The file is never read again (F1).
7. Move the copy to `done/` (sent or reverted) or `rejected/` (parse error, policy deny, cancel), and record the hash, claim time and outcome in the ledger.

`policy-engine run <file>` stays for development and tests.

### Tech stack

| Piece | Choice | Why |
|---|---|---|
| Engine | Rust, std only for files and locks (`File::try_lock`, `rename`, `OpenOptionsExt::custom_flags(O_NOFOLLOW)`, `MetadataExt`) | Already used in `store.rs`; no new dependency for the spool |
| Hash | `sha2` crate | RustCrypto, small, widely audited. Only new dependency |
| Group lookup | `libc::getgrnam` / `getgrouplist`, or `nix` | Needed to check the file owner is in `pe-submit` |
| Pipeline | Python stdlib: `os.open(O_CREAT\|O_EXCL)`, `os.fsync`, `os.replace` | Atomic on POSIX; no lock library |
| Install | A setup script (shell) that creates the user, group, dirs and modes | One-time, needs root; documented in the README |
| Rejected | `notify` crate, daemon, Unix socket, SQLite queue, file locks shared with the pipeline | Not needed for an on-demand CLI, or rely on the untrusted writer (F4) |

### What this does and doesn't protect

- **Protects:** the store, the keystore and every claimed request from the pipeline user and from other users; half-written files; double claims; replays of identical bytes.
- **Doesn't protect:** a file sitting in `inbox/` before it is claimed can still be changed or deleted by the pipeline user (it is theirs until then); root; a different request that is a genuine duplicate in meaning (new bytes). Staleness needs a creation time in the format (see Other factors).

## Open questions left

1. Should requests carry an id and creation time in the format (format change, needs I9), or should the engine rely on file mtime and the hash?
2. Batch claim: rename the whole batch folder into `inbox/`, or keep one file per payment and drop the manifest?
3. Where the spool lives on macOS (`/usr/local/var/policy-engine/` or `/Library/Application Support/`), and whether WSL users run it in the Linux filesystem only (yes, recommended: `/mnt/c` can't enforce Unix owners and modes).
