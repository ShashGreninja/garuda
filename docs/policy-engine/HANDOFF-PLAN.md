# Plan: Pipeline → Engine Handoff

**Branch:** `f030203-engine-user-handoff` (parent `f0302-logging-tagging-engine-user-and-handoff`) · **Status:** design decided (D29, refined by D59); engine side implemented (D60, I11, 2026-11-09). The setup script has not yet been run as root; the pipeline side is I30.

Background: [ARCHITECTURE.md](ARCHITECTURE.md) · [DECISIONS.md](DECISIONS.md) (D29, D59) · [INADEQUACIES.md](INADEQUACIES.md) (#1, #21, #26) · [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md)

The options weighed for D29 (storage S1–S6, access A1–A5, the "mutex" question) are in git history: `git show 0c3fe6f:docs/policy-engine/HANDOFF-PLAN.md`. D29's **Rejected** list summarises them.

## Question

Today the handoff is `policy-engine run <file>`: the pipeline writes a JSON file anywhere and a human passes its path to the engine. Anything running as the user can edit that file, the store, `batch.json`, `settings.json` and the keystore (INADEQUACIES #1). This plan moves the engine's state to a separate OS user and gives the pipeline a write-only drop box.

## Facts that constrain the answer

| # | Fact | Consequence |
|---|---|---|
| F1 | `run` parses the file once (`input::load`); the approval screen and `cast send` use only the resolved transactions. | Only the bytes read at claim time matter. The engine must read them once, from its own copy. |
| F2 | The approval screen and the policy password need a terminal (D15, D22, D24, D7). | No daemon. `sudo` keeps the terminal, so an on-demand CLI run as the engine user works unchanged. |
| F3 | Anything running as the same OS user can edit that user's files (INADEQUACIES #1). | Real protection needs a different OS user for the engine. |
| F4 | The pipeline is untrusted (LLM-shaped output). | A lock the pipeline must honour is never a security control. Atomic rename on the writer side, checks on the reader side. |
| F5 | `store.json`, `batch.json` and `settings.json` sit together in `$XDG_CONFIG_HOME/policy-engine/` or `$HOME/.config/policy-engine/` (`store.rs:21`, `batch/state.rs:102`, `multi/settings.rs:116`); `cast --account` reads `$HOME/.foundry/keystores`. | Giving the engine user the home `/var/lib/policy-engine` moves all of them with no path code. |
| F6 | The store already takes an exclusive `try_lock` on `store.lock` for the whole run and saves by temp file, fsync, rename. | Reuse both for the spool and for the name export. |
| F7 | The pipeline reads the engine's `store.json` for saved payer and payee names (`pipeline/core/directory.py` on `f0101_complete`, commit `f898438`, a pipeline-side choice not recorded in these docs). It uses them to ask "which wallet pays?", to check a name the model produced is saved, and to match an address in a document to a saved contact. It never shows addresses to the model. | Once the store is `0600` and owned by the engine user, the pipeline falls through to an empty directory without an error. The engine must export the names. |
| F8 | Several payees are one `pay` file with lists (D30, at most 100, D50); recurring is one `recurring` file (D57). | One file per request. No batch folders, no manifest. A 100-entry `recurring` file pretty-printed is about 13 KB. |
| F9 | `cast` comes from `~/.foundry/bin`; the RPC comes from `POLICY_RPC_URL` (`cast.rs:39`). | `sudo`'s `secure_path` drops the first and `env_reset` drops the second. Setup must install `cast` system-wide and keep the variable. |

## Answers (2026-11-08, 2026-11-09)

| Question | Answer |
|---|---|
| Same machine? | Yes, **separate OS user for the engine** |
| Who runs the pipeline? | **The human's login user** (member of `pe-submit`). Two users, not three |
| Background service? | **No.** On-demand CLI |
| Transport | **Spool directory, atomic rename on write, copy on claim** |
| Native Windows? macOS? | **No.** Linux, or WSL with everything (engine and pipeline) in the Linux filesystem |
| Where the pipeline gets names | **The engine exports `directory.json`** (payer and payee names and addresses only) |
| Replay check by hash | **No.** The hash is recorded for audit only; the approval screen is the gate |
| Demo path | **The spool is the main path** for the README and demo; `run <file>` stays for tests and development |

## Chosen design

### Users and access

- `policy-engine`: system user, home `/var/lib/policy-engine`. Owns the store, `batch.json`, `settings.json`, the keystores and the spool.
- `pe-submit`: group. The human's login user is its only member. Members can create files in `inbox/` and read `share/directory.json`, nothing else.
- The human runs every engine command as the engine user through a one-line wrapper:

  ```sh
  # /usr/local/bin/pe
  exec sudo -u policy-engine /usr/local/bin/policy-engine "$@"
  ```

  This covers `next`, `run`, `payer`, `payee`, `password`, `settings`, `batch` and `clear-pending`. `sudo` asks for the human's password (no `NOPASSWD`), so a process running as the human can't use it silently.

  **Changed by D68 (2026-11-11):** the rule is now `NOPASSWD`, so `pe` no longer asks for the sudo password. A process running as the human can run `pe`. Sending still needs the keystore password, and loosening policy or adding a payee needs the policy password; both are asked by the engine at a terminal. The OS user split still keeps every engine file out of the human's processes' reach.

### Layout

| Path (under `/var/lib/policy-engine/`) | Owner:group | Mode | Notes |
|---|---|---|---|
| `.` | `policy-engine:policy-engine` | `0711` | Others can traverse, not list |
| `.config/policy-engine/` (`store.json`, `store.lock`, `batch.json`, `settings.json`) | `policy-engine` | `0700` dir, `0600` files | Existing code creates these modes |
| `.foundry/keystores/` | `policy-engine` | `0700` | The human moves their keystores here once |
| `spool/` | `policy-engine:pe-submit` | `0710` | Group can traverse to `inbox/`, not list (D60) |
| `spool/inbox/` | `policy-engine:pe-submit` | `1730` | Group can create, can't list or read; sticky bit stops deleting others' files |
| `spool/processing/`, `spool/done/`, `spool/rejected/` | `policy-engine` | `0700` | Engine only |
| `share/` | `policy-engine:pe-submit` | `2750` | Setgid, so files the engine creates get group `pe-submit` without `chown` |
| `share/directory.json` | `policy-engine:pe-submit` | `0640` | Names and addresses only |

The spool path defaults to `$HOME/spool`, overridable with a global `--spool <dir>` (like `--store`) for tests.

### Pipeline side (writer)

Specified in [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (Transport); built by the pipeline owners with I1 (I30).

1. `os.open("inbox/.<uuid4>.tmp", O_WRONLY | O_CREAT | O_EXCL, 0o644)`. Mode `0644` because the engine user is in neither the human's group nor `pe-submit`; `inbox/`'s `1730` already keeps other users out.
2. Write the JSON, `os.fsync`, close.
3. `os.replace` to `inbox/<uuid4>.json`. The engine ignores dot files, so it only sees complete files.
4. Read saved names from `PIPELINE_DIRECTORY=/var/lib/policy-engine/share/directory.json`, not from `store.json`.

### Engine side: name export

Every `Store::save` of the default store (not a `--store` path) also writes `share/directory.json` the same way (temp file `0640`, fsync, rename); `Store::open` writes it too when it is missing, for a store moved in by hand (D60): `{"payers": [{"name", "address"}], "payees": [{"name", "address"}]}`. No caps, ledger, never-ask list or password hash. This is the shape `pipeline/core/directory.py` already reads. If `share/` doesn't exist (tests, development), the export is skipped.

### Engine side: `policy-engine next`

1. `Store::open`: takes the existing lock, so one run at a time.
2. Pick the oldest non-dot `inbox/*.json` (mtime, then name). None: print "inbox empty" and exit 0. Otherwise also print how many are left.
3. Open it with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK` (`O_NONBLOCK` so a FIFO can't hang the open). From `fstat` on that descriptor, refuse unless it is a regular file, `nlink == 1` and at most 64 KiB. Read at most 64 KiB + 1 bytes and refuse if more arrive. A refused entry is unlinked from `inbox/` so it can't block the queue; nothing is copied for it (D60).
4. SHA-256 the bytes. Write them to `processing/<utc-time>-<sha256[..16]>.json` (`0600`, fsync), then unlink the inbox file.
   - **Why copy, not rename:** the pipeline owns the inbox inode and could keep a descriptor open and write after a rename. The copy is the engine's own file.
5. `input::parse` the in-memory bytes. The file is never read again (F1).
   - `pay`: the existing `run` flow (refactored to take a parsed `Request` instead of a path). Each ledger entry records the request's SHA-256 in a new optional `request` field (serde default, so existing stores still load).
   - `recurring`: move the copy to `done/` and print the command to plan it (`pe batch plan <path>`); `batch` keeps reading files by path.
6. File the copy by the ledger entries this run reserved (D60): none → `rejected/` (parse error, refused by a check, policy denial, cancel, any error before signing); all settled (sent or reverted) → `done/`; any still pending (a send whose outcome is unknown) → it stays in `processing/` next to its pending entries. A killed run also leaves it there. `next` warns about every file in `processing/`.

The claimed copy's name and folder are the audit record: what the model proposed (the bytes), when it was claimed, and how it ended. The ledger's `request` field links each signed transaction back to it. Identical bytes submitted again are claimed like any other request; the approval screen decides.

`policy-engine run <file>` stays for development and tests.

### Setup script

`policy-engine/scripts/setup-engine-user.sh`, run once as root. Idempotent.

1. Create the `policy-engine` system user (home `/var/lib/policy-engine`, no login shell) and the `pe-submit` group; add the invoking human (`$SUDO_USER`) to `pe-submit`.
2. Create the directories in the layout table with their owners and modes.
3. Copy `cast` and the built `policy-engine` into `/usr/local/bin` (`secure_path` skips `~/.foundry/bin`, and the engine user can't read the human's home).
4. Write `/etc/sudoers.d/policy-engine` (checked with `visudo -c`):
   ```
   <human> ALL=(policy-engine) NOPASSWD: /usr/local/bin/policy-engine   # NOPASSWD since D68
   Defaults>policy-engine env_keep += "POLICY_RPC_URL"
   ```
5. Install the `pe` wrapper.
6. Print the remaining manual steps: log out and in (group membership), move keystores into the engine user's `.foundry/keystores`, re-add payers and payees with `pe payer add` / `pe payee add` (or move an existing `store.json` in), point the pipeline at `inbox/` and `share/directory.json`.

### Tech stack

| Piece | Choice | Why |
|---|---|---|
| Engine files | Rust std: `OpenOptionsExt::custom_flags(O_NOFOLLOW \| O_NONBLOCK)`, `MetadataExt`, `fs::rename`, `File::try_lock` | Already used in `store.rs` |
| Flag constants | `libc` (already a transitive dependency; add it explicitly) | `O_NOFOLLOW` and `O_NONBLOCK` values |
| Hash | `sha2` crate | RustCrypto, small, widely audited |
| Pipeline writer | Python stdlib: `os.open(O_CREAT \| O_EXCL)`, `os.fsync`, `os.replace` | Atomic within one directory on POSIX |
| Install | One shell script | One-time, needs root |
| Rejected | Daemon, inotify, Unix socket, SQLite queue, locks shared with the pipeline (D29); checking the file owner's group (the `1730` inbox already limits creators to `pe-submit`); refusing a repeated hash (blocks legitimate repeated payments, and the pipeline can write new requests anyway); a request id and creation time in the format (not needed once the hash isn't a gate); macOS paths (no user for it yet) | |

### Tests

- Unit: claim refuses a symlink, a FIFO, a hard link (`nlink > 1`), a file over 64 KiB and a dot file; claims the oldest; the copy is `0600` and the inbox file is gone.
- Unit: `directory.json` holds only names and addresses and is rewritten on save.
- Unit: a reserved ledger entry carries the run's request hash.
- Integration (`tests/spool.rs`, the binary with a temporary `HOME`, no chain): empty inbox, invalid JSON → `rejected/`, `recurring` → `done/` with the `pe batch plan` hint, a `pay` that fails before signing → `rejected/`, and opening the default store exports `share/directory.json` (since D68 `payee add` needs the policy password, so the test writes the store directly). A `config` request without a terminal is filed under `rejected/` and changes nothing; `query` refuses while `pipelineReads` is off (D69, D70). Sending through `next` needs a terminal for the approval screen, so it isn't automated; `next` calls the same `pay` flow as `run`, which `anvil.rs` and `multi_anvil.rs` cover (D60).
- The user and group separation can only be checked after running the setup script. The README gets a short manual check: as the human, `cat` the store fails, `ls inbox/` fails, writing into `inbox/` works, `cat share/directory.json` works.

## What this does and doesn't protect

- **Protects:** the store, `batch.json`, `settings.json`, the keystores and every claimed request from the human's own processes (the pipeline, an AI agent with shell access) and from other users; half-written files; double claims. Fixes INADEQUACIES #1, #21 and #26.
- **Doesn't protect:** a file in `inbox/` before it is claimed (the pipeline still owns it; the approval screen shows what was claimed); root; a process that gets the human's `sudo` password; the human approving a bad request on the screen; a keyed `POLICY_RPC_URL`, which still comes from the human's environment (INADEQUACIES #15 stays open). `share/directory.json` tells the pipeline every saved name and address, as reading `store.json` did before.

## Shared files touched

`main.rs` (new `next` subcommand, global `--spool`), `store.rs` (directory export, `LedgerEntry.request`), `Cargo.toml` (`sha2`, `libc`). The f010201 owner must be told before these change (AGENTS.md, Shared files).
