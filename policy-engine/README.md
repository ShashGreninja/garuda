# Policy engine

The policy engine checks a request from the extraction pipeline against your payer and payee lists and caps, shows you what will happen, and sends it on one of four pinned testnets: Sepolia, Ephemery, Hoodi or a local anvil chain. The daemon signs in its own process. It uses Foundry's `cast` only to read the chain and to broadcast the signed transaction (`cast publish`).

The engine runs as a daemon under its own OS user and listens on a Unix socket. You talk to it through `wallet`, a terminal app where you type what you want, such as "pay vinay 0.01". A rule-based mock inside `wallet` turns simple commands into requests. Anything it doesn't understand goes to the pipeline, which `wallet` starts as a sandboxed child process. The engine answers with an approval card. To approve a payment, type the wallet's keystore password on the card. The engine decrypts the key in its own process to sign, then wipes it.

Each request is one JSON object, and its `intent` field says what kind of request it is. The daemon runs `pay`, `config`, `recurring`, `request`, `wallet` and `network`, and answers the reads `status`, `history` and `insight`. It checks the other intents against the format and answers `unsupported`. [FEATURES.md](../docs/FEATURES.md) lists them. A `pay` request looks like this:

```json
{ "intent": "pay", "requested_at": 1794571200, "payer": "savings", "payees": ["alice", "0x0000000000000000000000000000000000000002"], "amounts": ["1.0", "0.5"] }
```

Each entry in `payees` is a saved name, a full `0x` address or an ENS name. `amounts[i]` is what `payees[i]` gets. A file can name up to 100 payees, each only once. `requested_at` is when you sent the prompt, in unix seconds. The engine refuses a request more than 10 minutes old, or more than 60 s ahead of its clock. It also rejects a file with no `intent` or `requested_at`, an unknown intent, unknown fields, lists of different lengths, malformed addresses, or amounts with more than 18 decimals. The daemon runs `recurring` requests (see the wallet section below). On the command line, `batch` plans and runs them. The full rules are in [PIPELINE-OUTPUT.md](../docs/PIPELINE-OUTPUT.md).

## Install

You need Rust and Foundry.

Rust:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

Foundry:

```sh
curl -L https://foundry.paradigm.xyz | bash
foundryup
```

Check all three tools:

```sh
cargo --version
cast --version
anvil --version
```

## Try the wallet on anvil

It runs as your own user, with no root and nothing to install:

```sh
policy-engine/scripts/demo.sh
```

The script starts anvil on port 8545 and creates a demo keystore. You choose its password, and the keystore gets 100 test ETH. Next you choose the policy password, and the script starts the daemon on a private socket. It seeds the daemon through that socket with the wallet `savings`, the payees rahul, anshika, parth and kabir with caps, six tags, and about 20 payments. The payments are single and batched. One is over a cap and goes through with the policy password, one goes to an unsaved address, and the set includes a weekly mandate and a deposit schedule whose first payment is made.

You choose both passwords when the script creates them. Then you type each one again for the seeding, which answers the engine's prompts. After that, the script prints a checklist of things to type and opens the wallet. The checklist is also saved in the temporary folder and printed again when you quit, since the wallet fills the screen. Everything lives in that folder and is deleted when you quit. Set `KEEP=1` to keep it.

To send one real payment on Sepolia instead (the check before every PR), point it at a funded Foundry keystore:

```sh
KEYSTORE=~/.foundry/keystores/<name> policy-engine/scripts/demo.sh sepolia
```

It seeds the same payees and tags, pays rahul 0.0001 ETH and prints the transaction hash. Set `RAHUL`, `ANSHIKA`, `PARTH`, `KABIR` and `STRANGER` to change the payee addresses (by default anvil's public dev accounts), and `POLICY_RPC_URL` to set the Sepolia RPC.

`demo.sh ephemery` (or `hoodi`) works the same way on that network, with a keystore funded there. In the wallet, `network sepolia` switches networks, `rpcs` lists the RPC providers, and `rpc add <network> <name> <url>` adds your own provider with the policy password.

You need the policy password to add a wallet or a payee, go over a cap or loosen policy. The wallet can't set the first one: anything you run can talk to the daemon, so whichever program asked first would choose it. Later, `set password` in the wallet changes it. The engine needs at least 4 characters. When you choose one in the wallet, it lists what makes a good password and rates yours as you type, and it won't take one rated below Fair. Going over a cap opens a popup with the payment, its fee and the total, and asks for the policy password there. The engine mixes a secret from the `pepper` file next to the store into its hash, so move or back up that file along with the store. `add wallet` asks for the policy password, then for the keystore password to check which address the file holds, and hands the engine the file, still encrypted. You can also type `add wallet travel` and pick the keystore file from a list. The engine does not create wallets. Make a new key with `cast wallet new`, which keeps your own copy, and then add it. Adding a payee shows the change and asks for the policy password. `pay` shows the card; type the keystore password and press Enter to sign and send, or press Esc to decline. In dev mode, questions like "how much did I spend" only work after `allow reads`. Type `/debug on` to see the SQL behind an answer. With the mock, the rows never go back to the pipeline. Type `help` for a list of topics. Type `help pay`, or any other topic, for its commands. The card's fee line shows the total network fee in gwei, with the same amount in ETH beside it. `history` shows the gas each payment paid, in gwei. The Home screen lists your schedules beside the latest payments.

For anything the mock doesn't understand, the wallet asks the pipeline. The pipeline is the Python program in `pipeline/`. The wallet starts it as a child process and talks to it over stdin and stdout ([PIPELINE-STDIO.md](../docs/PIPELINE-STDIO.md)). It uses the models you pick in the model setup, described below. In dev mode the wallet runs `<repo>/.venv/bin/python`, so run `uv sync` in the repo first. Pass `--pipeline <repo>` or set `EF_PIPELINE_DIR` to point it at another checkout. The child runs under Landlock. It can read its own install and the system directories, and it can write only to a private session directory, which is removed when the wallet exits. It can connect only to port 443, the Ollama port, and the port of any remote endpoint running on this machine. It never sees the socket, a prompt or a password. When it needs your names, it asks the wallet, which forwards only `context`, `schema` and `recent` queries to the engine. Text you paste, and any message with a link, goes to the pipeline. The pipeline treats pasted text as data, not as your instructions. If the pipeline isn't installed, crashes or sends something the wallet doesn't accept, the wallet says so and the mock answers. The next message that needs the pipeline starts it again. Its log is `pipeline.log` in the session directory. Some commands never reach the pipeline, so you type these yourself: `set password`, `allow reads`, `deny reads`, `add wallet <name> <file>`, `clear pending`, `remove tag`, `batch mode`, `speed up`, `cancel`, `watchdog`, `network`, the `rpc` commands, `history`, `tx`, `tags`, `pending`, `mandates`, the `pause`, `resume`, `cancel` and `revoke` mandate commands, `fund`, `withdraw`, `rotate executor`, `calibrate`, `responses`, `recent`, `context`, `onboard`, `model` and `setup models`. Type `help` to see the full list. The short form `add wallet travel` becomes a `wallet` request, but you still pick the file and type both passwords.

The pipeline uses two models. The P-LLM plans what each message asks for, and the Q-LLM reads attached files and web pages. The first time the wallet starts, it asks which model each one uses: a local Ollama model or a remote OpenAI-compatible endpoint, such as OpenRouter. You can also pick an optional fallback for when that model fails, and choose whether to use the fallback without asking, ask each time, or only report the failure. For a remote endpoint, the wallet asks for the base URL and the API key, which you type hidden. It then sends each model one short test call and saves the answers to `~/.config/wallet/models.json` (mode 0600). Until you finish setup, the mock answers. Esc postpones setup, and `setup models` starts it again. `PLLM_MODEL`, `QLLM_MODEL`, `OLLAMA_HOST` and `OPENROUTER_API_KEY` only fill in the defaults. Before a model goes remote, the wallet names the host and asks you to allow it. Names and addresses are masked before any remote call. The status line shows both models, in red when one may go remote.

`model` shows the settings, with keys only as set or unset. To change a model, run `model pllm local:qwen2.5:7b-instruct` or `model qllm remote:openrouter:meta-llama/llama-3.3-70b-instruct`. `model pllm fallback none` drops a fallback, and `model pllm on_fail auto` changes what happens on a failure. `model remote openrouter url <url>` and `model remote openrouter key` set an endpoint. `model local host http://127.0.0.1:11434` moves Ollama, and it must stay on this machine. `model ping` tests the models. When a model fails mid-message and you answer "always" or "never" to the fallback question, that choice is saved too.

On a fresh install (no wallet yet, or no policy password), the wallet walks you through setup once the pipeline is running. Type `onboard` to start it again at any time. Type `onboard stop`, or press Esc, to leave it. The questions are fixed in the wallet's code, never written by a model. They cover the policy password, which keystores to add, who you pay, any caps, and which network and RPC provider to use. The wallet can't set the first policy password, so that step shows the command to run as the engine's user and waits for `done` or `skip`. Don't type the password into the wallet.

You answer the other questions in your own words, for example "alice is 0x… and bob is bob.eth". Each answer is a normal message. The mock tries it first. If the mock doesn't handle it, the answer goes to the pipeline with the question attached as context, so the model knows what you're answering. Whatever the pipeline plans goes through the engine's usual cards and prompts. After each answer, type `more` to answer again, or `next` or `skip` to move on. Type an RPC URL only as `rpc add <network> <name> <url>`, which keeps it in the wallet. At the end, the wallet reads your wallet and payee names from the engine and shows example prompts that use them.

Some commands never go to a model, so you always type them yourself: `set password`, `allow reads`, `deny reads`, `add wallet <name> <file>`, `clear pending`, `remove tag`, `batch mode`, `recurring method`, `use wallet`, `speed up`, `cancel`, `watchdog`, `network`, the `rpc` and `model` commands, `mandates`, `fund`, `withdraw`, `rotate executor`, `calibrate`, `responses`, `recent` and `context`. `help` lists them all. The short form `add wallet travel` goes to the pipeline, which turns it into a `wallet` request. You still pick the file and type both passwords.

Press F6, or type `/prefs`, to open Preferences. You can also click ⚙ at the top. It holds the default wallet, the batching mode, the recurring method, the watchdog, pipeline reads and the models. Use ↑/↓ to pick a row, ←/→ to change its value, and Enter to apply it. Settings the engine keeps ask for the policy password. `batch mode ask` and `recurring method ask` clear a saved default, so the wallet asks each time. `recurring method 7702` or `recurring method batch_payer` saves one.

The Preferences card also shows the Planner's model (the P-LLM) and the Extractor's (the Q-LLM). The Extractor can use the Planner's model or its own. A model you type there, such as `local:llama3.1` or `remote:openrouter:<model>`, runs through the same `model` command, so the wallet still asks before a role goes remote. Endpoints, keys and fallbacks are set in model setup. Pick Model setup in the card, or type `setup models`.

The wallet can also take a preference asked in words, such as "always ask me how to batch" or "use my travel wallet", once the pipeline sends it as a preference answer (pipeline I47). Even then, it only opens Preferences with that value already picked. Nothing changes until you press Enter. A URL or a key can never be set this way.

To file a payment under a tag, add it to the pay: `pay vinay 0.01 tag rent`. The tag has to exist already; the engine refuses one it doesn't know. If you say what a payment is for and none of your tags fit, the model suggests a new one and waits for your answer. Say yes and it adds the tag, then pays. To add one yourself, type `add tag rent`. With reads on, `history` lists payments (`history 7d`, `history 2026-06 tag rent to vinay`). `tx <hash>` shows one payment with its receipt, and anything the node said when it refused a broadcast. `tags` lists your tags. `pending` shows payments whose outcome isn't known yet. `responses` lists the engine's latest answers to your requests. `remove tag rent` hides a tag from new payments. The daemon checks pending payments against the chain when it starts and every 5 minutes. `clear pending` runs that check right away, then asks about each payment still stuck. Marking one not paid frees room under the weekly cap, so it needs the policy password. A payment whose nonce hasn't been used by another transaction can still be mined, so `clear pending` won't offer to mark it not paid.

One line can hold several requests. The pipeline turns "add rahul 0x… as a payee with a 5 ETH cap and send him 2 ETH" into two steps. With the mock, you separate the requests with `;` or `then`. The engine runs the steps in order, asks about each one as usual, and stops at the first one you decline.

On Sepolia you can pay an ENS name: `pay alice.eth 0.01`. The engine looks it up, and the card shows the address it found and whether that address's primary name agrees. Only plain `.eth` names work. `add payee alice alice.eth` saves the payee with that address, and later payments to `alice` or `alice.eth` use it on any network without looking the name up again.

To pay several people at once, put them in one request: `pay vinay 0.01 and rahul 0.02` (the pipeline also accepts other wordings). Before the card, the wallet asks how to send them. In mode B they all go in one transaction, so either everyone is paid or no one is. Mode B.2 also batches them, but a payment that fails is skipped and its ETH refunded while the rest go through. Mode B.1 fails per chunk, and through the daemon everything fits in one chunk, so it acts like B. In mode A each payment is its own transaction and fails on its own. A payee whose address holds contract code always gets its own transaction. The first batch from a wallet deploys a small BatchPayer contract that only that wallet can call; you approve the deploy on its own card, and then the payments' card shows the mode and which payments share a transaction. The popup marks your saved default and opens on it. To make your pick the new default, press `r` before Enter. That asks for the policy password. A pick for just this payment needs none. `batch mode A` (or B, B.1, B.2) also changes the default, and it asks for the policy password.

If a payment isn't mined within 3 blocks, or its fee drops below the network's base fee, the wallet asks what to do: wait 3 more blocks, speed it up, cancel it or stop watching. Speeding up sends the same payment again at the same nonce with higher fees. Cancelling sends 0 ETH to your own wallet at that nonce, so the payment can't go through. Either way you see a card first and approve it with your keystore password, and the daemon records whichever transaction gets mined. For a payment that was already left pending, type `speed up <hash>` or `cancel <hash>`. `watchdog off` stops the questions and asks for the policy password; `watchdog on` brings them back.

To pay someone on a schedule, type `/recurring every week pay vinay 0.01 4 times` (`/recurring every day pay vinay 0.01 4 times` and `/recurring every month pay vinay 0.01 4 times` work too; add `start 2026-12-01` to begin later). You approve the whole schedule once, on one card, with your keystore password. Before the card, the wallet asks how to pay it. Each payee can collect from your wallet (EIP-7702). Or you can deposit the payments now, and the engine pays each one when it is due. Your saved choice is marked, and `r` saves a new one. If each payee collects, your wallet gets an EIP-7702 delegation to the engine's MandateExecutor contract the first time. On a network that does not have the contract yet, the same card deploys it. From then on each payee collects their own payments as they fall due, from any wallet, by calling `collect(id)` on your wallet's address, and you aren't asked again. A payment the payee doesn't collect stays collectable, so a payee who waits three weeks takes three payments at once. `mandates` lists your schedules and what each payee can collect now. `pause mandate 3`, `resume mandate 3` and `cancel mandate 3` each show a card; add `pay missed` to the resume to keep the payments that fell due while it was paused. `revoke mandates` cancels them all and removes the delegation. Each collected payment shows up in `history` as `recurring: vinay #3 2/4` and counts toward the payee's weekly cap in the week it was due. What a schedule can still collect this week counts against the cap too.

If you'd rather the engine paid than wait for the payee to collect, add `by deposit`: `/recurring every week pay vinay 0.01 4 times by deposit`. The card then deploys a RecurringPayer contract for your wallet holding the schedule and a deposit for all of it (`deposit 2` deposits two payments per payee instead), and sends a small gas budget to an executor key the engine keeps for your wallet. Every few minutes the daemon checks what is due and has that key pay it from the deposit. You aren't asked again. The key can only pay what is due: it can't withdraw, add a payee or change an amount. `align 3` lets a payment go up to three days early so nearby payments share a transaction, and `skip missed` pays only the latest of several overdue payments. `mandates` shows the deposit and the executor's gas money, with a warning when either runs short. `fund deposit 0.1 gas 0.01` tops them up, `withdraw all and gas` takes everything back, and `rotate executor` swaps in a new key. If the deposit can't cover a payment, it's logged as unpaid and paid on the next run after you top it up.

To attach a file to a payment, press Ctrl+O before you ask and type, paste or drag in its path. Tab completes the path, and Enter attaches the file. Typing `attach ~/invoice.pdf` does the same. The wallet copies the file into its session directory, and the pipeline checks it for hidden instructions. `safety easy`, `safety medium` or `safety hard` sets how strict that check is for files attached afterwards. While a file is attached, your messages go to the pipeline, which decides which payment the file belongs to, so "pay this invoice" works. The input box shows what is attached. Ctrl+D (or `detach`) drops all of it. The card lists each file with its size and the start of its SHA-256. The engine stores the files only if you approve. `tx <hash>` lists them later. You can attach up to 512 KB in total.

To ask someone to pay you, type `request 0.5 eth from alice` (or `ask alice for 0.5`). To receive in another wallet, add `into savings`. You confirm a card, and the engine gives you an `ethereum:` link to send them. Nothing leaves your wallet. The engine doesn't watch the chain, so once alice has paid, type `mark request 3 paid`. To close a request that won't be paid, type `cancel request 3`. Both ask you to confirm. `requests` lists them all with their status.

In a terminal at least 100 columns wide, a side panel sits next to the chat. It shows either the card (the one waiting for your approval, or the last one and how it ended) or your latest 20 payments, with pending ones in yellow and a batch's payments grouped under the first. F2 hides or shows it, F3 or Tab switches between card and history, and Shift+↑/↓ scroll the history; typing `panel on`, `panel off`, `panel card` or `panel history` does the same. The history needs pipeline reads on (`allow reads`). Cards and passwords still open in the popup, so the panel can't hide a card that's waiting for you.

You can edit what you type in the prompt box. ←/→ move the cursor, and holding Ctrl jumps a word. Home and End go to the start and end of the line. Alt+Enter or Ctrl+J starts a new line, and so does Shift+Enter if your terminal supports it. Enter sends. ↑ and ↓ bring back earlier prompts, which the wallet keeps in memory and doesn't write to disk. PgUp and PgDn scroll the chat. Esc clears the box, and Ctrl+C or `quit` exits. Press `?` in an empty prompt box to see every shortcut; any key closes the list. While a popup is open, the bar at the bottom shows that popup's keys. The chat and the panel round amounts to 6 decimals and shorten addresses to `0xC511…37f7`. The approval card always shows the exact amount and the full address.

The wallet opens on Home. The top bar always shows the wallet you pay from, its balance and a badge for the network: green `LOCAL · test funds` on anvil, yellow `TESTNET` on Sepolia, Ephemery and Hoodi. Home has tiles for your balance, today and the last 7 days, a chart of what you sent each day, your spending by tag, your latest payments and the last few chat lines. Its numbers need pipeline reads (`allow reads`). They come from fixed queries the wallet writes itself, and the model plays no part in them. Send anything, or press Enter on an empty box, to open the chat. F1 or `/home` goes back to Home. Alt+← and Alt+→ move back and forward like a browser, and Esc on an empty box goes back too. `/chart` puts the same charts in the chat. While the wallet works on a request, a line above the box says what it's doing: reading your request, checking it against your security rules or fetching wallet data.

On the approval card, F4 opens a tag picker for the selected payment. It lists the current tag, the suggested one and your other tags, narrows them as you type, and offers a new tag when nothing matches. ↑/↓ choose and Enter picks. F5 links the payee to its tag.

When the engine's policy refuses something, the chat shows a red POLICY BLOCK. Security warnings are amber. A message that tries to get around the wallet's rules isn't sent, and three of those in ten minutes flag the session: FLAGGED appears in the top bar and every card comes with a reminder. If you add a contact whose address or name is already saved, the wallet stops before anything is asked and says what you can do instead. The guard is only a list of phrases. The engine still checks every request, and you still approve every card.

The chat and the side panel shorten every address to `0xC511…37f7`. Transaction hashes are shortened the same way. Point the mouse at one to see it in full, or click it to copy it. The wallet asks the terminal to copy it. It also uses `wl-copy`, `xsel` or `xclip` if one is installed, because GNOME Terminal and other VTE terminals ignore that request. Popups keep addresses whole, the approval card included. Clicks also work on popup buttons, on the Home and Chat tabs at the top, on the panel's Card and History tabs, on a payment in a card to select it, and in the prompt box to move the cursor. The wheel scrolls the chat. Drag to select text inside the box where you started, whether that is the chat, the side panel or a Home tile. Let go and the selection is copied, with shortened addresses and hashes written out in full. To select across the whole width and into the side panel, use your terminal's own selection: hold Shift, or run `/mouse off` first. Type `/mouse off` to give the mouse back and `/mouse on` to take it again, or start the wallet with `WALLET_MOUSE=off`. Set `NO_COLOR` to draw without colours (badges and banners show reversed instead), and `WALLET_ASCII=1` to draw only plain ASCII characters.

Some requests skip the model and go straight to the engine, so the answer comes back at once: `/balance`, `/caps`, `/contacts`, `/history 5`, `/tags`, `/pending`, `/requests` and `/status`. Plain phrases like "balance", "my contacts" or "show me the last 5 transactions" work the same way. Type `/` to see the list at the bottom of the screen, and press Tab to complete a name. Answers show up as tables. Contacts list their tag and caps. Payments list the amount, gas and status, and the newest payment sits last, just above the prompt. `/debug on` also shows the JSON the pipeline sent and the SQL it ran, and `/debug off` hides them again. Click the network badge at the top to choose a different network from the list. The engine still asks you to confirm before it switches. `/clear` empties the chat, and the model forgets it too. Click the wallet name at the top, or type `use wallet travel`, to make another wallet the default until you close the wallet. Home then shows that wallet's numbers. After a network switch, the balance shows `… ETH` until the new chain's balance arrives.

## Create a keystore account

Keys stay in Foundry keystores. The daemon decrypts one in memory only while signing a payment you approved, with the password you typed on the card (D74). The command-line path below passes the keystore name to `cast --account` instead, and `cast` decrypts and signs.

Create a new account:

```sh
cast wallet new savings
```

Or import an existing key:

```sh
cast wallet import savings --interactive
```

Both commands ask for a keystore password. Do not pass `--private-key`. The interactive prompt keeps the key out of your shell history and the process list.

## Use the command line

The rest of this section covers the older command-line path. It handles what the daemon doesn't do yet: batching through an EIP-7702 delegation, splitting a batch into several chunks, and switching the batching mode on the approval screen. The commands work on whatever store you point them at. Run them from `policy-engine/engine/`, which the paths below assume. Once the engine runs as a service, only its own user can open that store.

## Add a payer and a payee

A payer is a wallet name, its address and the keystore account that signs for it:

```sh
cargo run -- payer add savings 0xYourAddress savings
```

A payee is a name, its address and optional caps:

```sh
cargo run -- payee add alice 0xAliceAddress --tx-cap 0.5 --weekly-cap 1
```

Caps are in ETH. Adding a payee asks for the policy password, or asks you to create one if you haven't yet. That password is separate from the keystore password and is used to add payees, override a cap or loosen policy.

List what is saved:

```sh
cargo run -- payer list
cargo run -- payee list
```

## Run a payment

```sh
cargo run -- run ../../pipeline-outputs/valid/pay.json --network sepolia --tag food
```

`--tag` is the category the user picked before the payment. If the tag does not exist, a
terminal run offers to create it. A script must add it first with `tag add`. Without `--tag`,
the payment is recorded under `uncategorized`.

The engine resolves the names, checks the caps, runs preflight, and prints the approval screen. The screen shows both full addresses, the balance before and after, the most that gas and the whole payment can cost, cap usage, and a testnet notice. Nothing is sent until you answer `y`, and the default answer is cancel. The prompt needs a terminal on both stdin and stdout, so a non-interactive or redirected run sends nothing.

With several payees, the screen starts with a reminder of your batching mode. Then it lists every transaction with its payments, amounts and cap usage, followed by the totals. When more than one payee is over a cap, a single policy password covers all of them. Use the arrow keys and Page Up/Down to scroll. Nothing is sent until you press `y`. Press `m` to use another mode for this run; it asks for the policy password, and three wrong tries cancel the run.

After `y`, the engine sends every transaction and watches them. If one isn't mined after 3 blocks, it tells you what's waiting behind it and asks what to do: wait, speed it up with fees 12.5% higher, cancel it, or stop watching. At the end it lists every payment by id (like `R-bec6155f-C1-P3`) with its address, amount and outcome, then the ones that weren't paid.

When a send fails, or you stop watching, the payment stays pending and still counts toward the payee's weekly cap. Settle it with:

```sh
cargo run -- clear-pending --network sepolia
```

The command looks up each pending payment's transaction hash, or a hash you give it. If there's no receipt, you say whether it was paid. Answering "not paid" needs the policy password.

## History and tags

A single-payment `run` is written to SQLite before it is broadcast, then updated from the
receipt. The default file is
`$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to
`~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file.

The weekly cap still counts the ledger in `store.json` for every command, so it also covers
multi-payee and batch payments, which do not write a history row yet (D66, I34).

Tags are a flat list owned by the user. Add one before a payment:

```sh
cargo run -- tag add food
cargo run -- tag list
cargo run -- tag remove food
```

`tag remove` hides the tag and keeps it on past payments. If you pass `run --tag` a tag that
doesn't exist yet, the engine asks at the terminal whether to create it, and saves it only if
you approve the payment.

Read the history:

```sh
cargo run -- log
cargo run -- log --since 7d --tag food
cargo run -- log --month 2026-06
cargo run -- log --payee alice --status pending
cargo run -- log --tx 0x...
cargo run -- log --json
cargo run -- log --csv
```

`--since` and `--until` accept a span (`7d`, `24h`, `30m`), a date (`2026-06-30`), a month
(`2026-06`) or a year (`2026`). `--until` is exclusive. Times are stored in UTC, so convert
the user's local window to UTC before you pass it in.

`log` opens the database read-only, so it cannot change a payment or a cap. `reconcile` is the
only command in the history database outside `run` that writes:

```sh
cargo run -- reconcile --network sepolia
cargo run -- reconcile --network sepolia --accept-reverted
```

It checks pending payments that have a transaction hash and leaves the rest alone. A pending
row has a hash when `cast send` failed after printing a receipt. A reverted receipt changes the
row only with `--accept-reverted`, which asks for the policy password, because one RPC provider
must not be able to rewrite the record by itself. `reconcile` writes to the history and nothing
else, so to settle the pending entry that still counts toward the cap, use `clear-pending`.

## Run the engine as a service

On Linux, the setup script installs the engine as a systemd service under its own user, `policy-engine`. Your programs can't read its store, history or keystores, or attach to the process.

```sh
cd policy-engine && cargo build --release && cd ..
sudo policy-engine/scripts/setup-engine-user.sh                # dev mode; pass cast's path if it isn't in ~/.foundry/bin
sudo policy-engine/scripts/setup-engine-user.sh --mode setgid  # only the wallet can reach the engine
```

The script creates the `policy-engine` user and the `pe-clients` group. It copies `cast`, `policy-engine` and `wallet` into `/usr/local/bin`, installs `policy-engine.service`, asks you to choose the policy password and starts the service. It also removes the `pe` wrapper and the sudo rule an older setup left behind. You can run it again safely. Without `--mode` it keeps the mode you installed last.

The mode decides who can open the engine's socket:

| Mode | Who can connect | Reads (history, caps, questions) |
|---|---|---|
| `dev` (default) | You and anything you run: the script adds you to `pe-clients` | Only after `allow reads` |
| `setgid` | Only `wallet`, installed setgid `pe-clients` and runnable by you alone; the script takes you out of the group | Open to the wallet |

Use `dev` while you work on the code, because every `cargo build` makes a wallet without the setgid bit. `setgid` needs `setfacl` (from the `acl` package). It also installs the pipeline under `/opt/ef-pipeline`, owned by root: a copy of this checkout, a Python 3.14 venv, Chromium and the injection model, which needs `uv` and network access. The pipeline runs as you, without the group. The wallet refuses to start it unless every directory from the interpreter up to `/` is owned by root and writable only by root. Root ownership stops the pipeline, and anything else you run, from rewriting those files. After you pull pipeline changes, run the script again. Switch back with `--mode dev`.

Log out and back in so the group change applies. In `setgid` mode, log out of every session, because older ones still hold the group. Then open the wallet and set it up:

```sh
wallet
```

```text
add wallet savings ~/.foundry/keystores/savings
```

The daemon listens on `/run/policy-engine/engine.sock`, which only `pe-clients` members can open. It uses Sepolia by default; put `POLICY_NETWORK` and `POLICY_RPC_URL` in `/etc/policy-engine/env` and run `sudo systemctl restart policy-engine` to change that. Its log is `journalctl -u policy-engine`.

In `dev` mode anything you run as yourself can open the socket, the same way the wallet does. In `setgid` mode a program has to go through the wallet, though it can still start one and type into it. Either way it can't sign without the keystore password or loosen policy without the policy password. The engine's other limits are in [INADEQUACIES.md](../docs/policy-engine/INADEQUACIES.md). The messages on the socket are in [ENGINE-SOCKET.md](../docs/ENGINE-SOCKET.md).

To check the separation, run these as your login user:

```sh
cat /var/lib/policy-engine/.config/policy-engine/store.json   # Permission denied
ls /var/lib/policy-engine/.foundry/keystores                 # Permission denied
```

In `setgid` mode, also check that only the wallet gets in:

```sh
ls -l /usr/local/bin/wallet            # -rwxr-s---+ root pe-clients
id -nG                                 # no pe-clients
python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect("/run/policy-engine/engine.sock")'   # PermissionError
grep Gid /proc/$(pgrep -n wallet)/status   # with the wallet open: four times your own gid, not pe-clients
```

## Batching mode

A request with several payees runs in the mode you saved:

| Mode | How it sends | If one payment fails |
|---|---|---|
| A | One transaction per payment | The other payments still go through |
| B (default) | One batch transaction | Nobody is paid |
| B.1 | Batches in chunks | Only that payment's chunk goes unpaid |
| B.2 | Batches in chunks | Only that payment is skipped, and its ETH comes back in the same transaction |

Choose the mode, and each wallet's batching method, with:

```sh
cargo run -- settings
```

Every change asks for the policy password. If you don't have one yet, it asks you to create one first.

The first time a wallet sends a batch, the engine asks how it should batch: through a BatchPayer contract you deploy once, or through an EIP-7702 delegation of the wallet itself. Each setup has its own approval screen. Payees that are contracts are always paid in separate transactions. The approval screen also says when mode A would cost less gas for that run.

## Networks and RPC

The engine knows four networks, and no RPC provider can send it anywhere else.

| Network | Chain ID | Built-in providers |
|---|---|---|
| `sepolia` | 11155111 | `publicnode` (`https://ethereum-sepolia-rpc.publicnode.com`) |
| `ephemery` | 39438000 plus the iteration; it changes at each reset, about every 28 days | `ephemery-dev` (`https://rpc.ephemery.dev`), `bordel` (`https://otter.bordel.wtf/erigon`) |
| `hoodi` | 560048 | `publicnode` (`https://ethereum-hoodi-rpc.publicnode.com`) |
| `anvil` | 31337 | `local` (`http://127.0.0.1:8545`) |

In the wallet, `network ephemery` moves the daemon to Ephemery. `rpcs` lists every network with its providers and marks the ones in use. `rpc add ephemery ours https://node.example/<key>` adds your own provider and asks for the policy password. `rpc use ours` routes the active network through it, and `rpc remove ours` deletes it. The built-in providers can't be removed. Before the engine adds or switches to a provider, and before every payment, it asks the provider for its chain ID and refuses one that doesn't match the network. A URL can hold an API key, so the engine keeps it in its own `store.json` and only ever shows `https://host`. You type these commands yourself. They never go to the model.

The daemon starts on `--network` (default `sepolia`), and `POLICY_RPC_URL` replaces Sepolia's URL at startup. The value must start with `http://` or `https://`. A network you pick in the wallet takes precedence over `--network`, including after a restart. The CLI commands take `--network` with any of the four names, and they use the first built-in provider. On Sepolia, `POLICY_RPC_URL` replaces it if set. Do not commit a URL that contains an API key.

Any other network name is rejected, so the engine cannot reach mainnet.

## Get test ETH

Sepolia faucets are listed in the [eth-clients/sepolia README](https://github.com/eth-clients/sepolia). Some faucets need a login or a minimum balance on another network.

Anvil needs no faucet. Its default accounts are funded, and `anvil_setBalance` can fund any address for a test.

## Run against anvil

Start a local chain:

```sh
anvil
```

In another terminal, add the anvil payer and payee, then run:

```sh
cargo run -- payer add savings <anvil-address> savings
cargo run -- payee add alice <anvil-address> --tx-cap 0.5 --weekly-cap 1
cargo run -- run ../../pipeline-outputs/valid/pay.json --network anvil
```

The keystore account passed to `payer add` must exist. Import one of anvil's printed dev keys with `cast wallet import`, and use it only on the local chain.

## Recurring payments

`batch` reads the pipeline's `recurring` output, such as [`pipeline-outputs/valid/recurring.json`](../pipeline-outputs/valid/recurring.json):

```json
{
  "intent": "recurring",
  "requested_at": 1794571200,
  "payer": "savings",
  "payees": ["alice", "0x0000000000000000000000000000000000000002"],
  "amounts": ["0.1", "0.25"],
  "starts": ["2026-12-01", "2026-12-15"],
  "every": ["week", "month"],
  "counts": [4, 6],
  "caps": ["0.15", "0.25"]
}
```

Each payee becomes one mandate. It pays that amount every `day`, `week` or `month` from its start date, `counts` times, and never more than its cap. The mandate's id, which `pause`, `resume` and `clear-pending` take as `<id>`, is the payee name with spaces turned into `_`. For an address it's `addr-` plus the first 8 and last 4 hex digits. Dates are UTC, and a start date can't be earlier than the day of the first `batch run`. Payee names must already be in your payee list.

### Should you batch?

```sh
cargo run -- batch plan recurring.json --network sepolia
```

This sends nothing. It measures gas on a local anvil fork of the network and prices the whole schedule four ways: separate transfers, one recurring contract per mandate, a BatchPayer contract, and an EIP-7702 delegated wallet. It recommends batching only when that beats the cheaper of the first two, and it names the execution day where batching breaks even. Payments due on different days batch together only if you let them go a few days early with `--align-days`.

Sepolia uses Glamsterdam gas pricing, where deploying a contract is expensive, so batching there usually needs many payees a day or many cycles. The plan prints the numbers for your schedule.

### Set it up and pay

```sh
cargo run -- batch setup recurring.json --network sepolia
cargo run -- batch run recurring.json --network sepolia
```

`setup` explains both batching methods and their risks, then lets you pick one or cancel. The BatchPayer contract is the safer choice. The EIP-7702 delegation costs less, but it lets code act for your whole wallet until you run `batch revoke`.

`run` pays every cycle that's due. It checks the caps for each payment, shows one approval screen with every payment and full addresses, and sends nothing until you answer `y`. If a send fails and the outcome is unknown, those cycles stay blocked until you run `batch clear-pending`.

Missed a few cycles? `batch run --skip-missed` pays only the latest overdue cycle of each mandate. The earlier ones are listed on the approval screen and never paid. `batch pause <file> <id>` stops one mandate. `batch resume <file> <id>` starts it again and skips the cycles it missed while paused, unless you add `--pay-missed`.

`batch calibrate` measures gas again. Progress and the gas measurements live in `batch.json`, next to `store.json`. Don't commit it.

## Tests

```sh
cd policy-engine
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

`tests/render.rs` holds the approval-screen snapshots. `tests/anvil.rs` starts a local chain, creates a throwaway keystore, and checks a transfer, a chain-ID mismatch, insufficient funds, and a mismatched `--from`. The anvil test needs `cast` and `anvil` on `PATH`. The `storage` and `log` unit tests use a temporary database and need no chain.

`tests/daemon.rs` starts the daemon against anvil and talks to it over its socket the way the wallet does. It sets the policy password, adds a wallet from a keystore made by `cast wallet new`, allows reads, approves a payee, pays with the keystore password after one wrong try, and checks the balance on chain. It also checks that going over a cap asks for the policy password, that declining sends nothing, that a second client can read while the first waits at the card, and that the history answers a SQL query.

`tests/multi_anvil.rs` sends multi-payee runs on a local chain: a B.2 refund, a reverted chunk that doesn't block the next one, a failed broadcast whose nonce is reused, a stuck transaction that is sped up, and one that is cancelled.

`tests/networks.rs` checks the network rules. It refuses a provider on the wrong chain, rejects an unpinned network, keeps the built-in providers from being removed, and confirms that switching networks works.

`tests/batch_anvil.rs` runs batching on two local chains, one with mainnet's current rules (`--hardfork osaka`) and one with Sepolia's (`--hardfork amsterdam`). It also checks that the embedded contract bytecode matches what `forge` builds, so it needs `forge` on `PATH` too. The contracts have their own tests:

```sh
cd contracts && forge test
```

## Store and history

Config lives in `$XDG_CONFIG_HOME/policy-engine/store.json`, or in `~/.config/policy-engine/store.json` if `$XDG_CONFIG_HOME` isn't set. Use `--store <path>` for another file. The store holds the payer and payee lists, the caps, the peppered Argon2id hash of the policy password, the spend ledger that the weekly cap counts, your RPC providers and the active network. The `pepper` file next to it is part of the password hash. Without it the password can't be checked, so back it up and move it together with the store. The engine also keeps `tries.json`, `batch.json`, `settings.json` and `executors/` next to it.

History lives in `$XDG_STATE_HOME/policy-engine/policy-engine.db`, falling back to `~/.local/state/policy-engine/policy-engine.db`. Use `--db <path>` for another file. It holds transaction rows, tags and attachment pointers, and the ledger is copied into it once on the first run.

Both files are written with `0600` permissions and are never committed. Under the service, `HOME` is `/var/lib/policy-engine`, so they live under that folder, and the keystores are in `/var/lib/policy-engine/.foundry/keystores`.

## More detail

- [Architecture](../docs/policy-engine/ARCHITECTURE.md)
- [Decisions](../docs/policy-engine/DECISIONS.md)
- [Open issues](../docs/policy-engine/ISSUES.md)
- [Known limits](../docs/policy-engine/INADEQUACIES.md)
