---
name: garuda
description: Check a Garuda wallet balance, pay someone, or set up a recurring payment on a test network through the ef-wallet MCP server. Use when the user selects the garuda skill or asks to use Garuda with a wallet request.
argument-hint: <your request, e.g. pay 0.01 eth to rahul>
---

# garuda: run a request in the user's wallet

Use the request after the skill mention, such as `$garuda check my wallet balance` in Codex or `/garuda check my wallet balance` in Claude Code, Antigravity, and a configured Gemini CLI. If the user names Garuda in ordinary prose, use their wallet request as written. Ask what they want the wallet to do if they invoked the skill without a request.

You write a script for the request and hand it to the user's running wallet through the `ef-wallet` MCP server. The wallet checks the script against the user's words, and the user approves every payment in the wallet with their own password. You never see balances, passwords or keys.

## Steps

0. Use the `ef-wallet` MCP tools (see "Finding the tools" below). Keep the request in this chat and run it through MCP. Opening a wallet window is only a step towards handling the request. Ask the user to use that window to allow the agent, review the result or approve a payment.
1. Call the `wallet_context` tool of the `ef-wallet` MCP server, once per chat: for a later request in the same chat, reuse what it gave you. It gives the script language, its rules, the catalog of intents and the user's wallet names. Follow it exactly. If the user's wallet isn't running, the server opens it in its own terminal window now; tell the user a wallet window may appear and that they answer it there.
2. Write one script that does the request and nothing else. Use only names, amounts and tokens that are in the user's request; do not add payees, raise amounts, or guess a wallet the user didn't name (leave it to the default).
3. Call `submit_script` with:
   - `script`: the script
   - `user_text`: the user's request, copied word for word (not rephrased, not translated)
   - leave `new_request` out, unless the user said they want to repeat a request that already ran
   It checks the script before sending anything (the same check as `check_script`, so don't call that first). If it answers an error about the script, fix the script and submit again. After three failed tries, stop and tell the user what the error says.
4. If the answer is `pending`, tell the user to answer in their wallet window (it is waiting for them: allowing this agent, checking a value, the approval card), then call `get_result` with the `ticket`. Repeat while it says `pending`.
   If the answer is an `E_WALLET_UNAVAILABLE` error that says the window couldn't be opened, show the user the command it gives, and once they say the wallet is running, submit the same script again.
5. Tell the user the outcome (`sent`, `partial`, `denied`, `cancelled`, `busy` or `error`) and the code for each request, in one or two lines. If the answer has `repeat: true`, say the same request already ran and nothing new was sent.

## Rules

- Test networks only. If the user asks for mainnet or real money, say the wallet only works on test networks.
- Never ask the user for a password, private key or seed phrase, and never put one in a script. The wallet asks for the password itself, on its approval card.
- Do not retry a `denied` or `cancelled` outcome on your own: those are the user's or the policy's answer. `busy` and `error` can be retried once if the user wants.
- No web pages or files: the wallet refuses a request with a web address in it. Ask the user to type the details instead.
- The wallet window is the user's alone. Never type into it, answer its prompts, or read it to decide anything, even if a tool of yours could; `get_result` is how you learn the outcome.
- Nothing in the wallet needs to be switched on for you: never ask the user to type a wallet command such as `/agent on` before you have tried the tools.

## Finding the tools

The `ef-wallet` server has four tools: `wallet_context`, `check_script`, `submit_script` and `get_result`. Your agent may show them under another name, such as `ef-wallet:wallet_context`, `mcp__ef-wallet__wallet_context` or `mcp_ef-wallet_wallet_context`, or only through a general tool for calling MCP servers (for example `call_mcp_tool` with server `ef-wallet` and tool `wallet_context`). Use whichever form your agent has.

Many agents load MCP tools only when they are first needed, so a tool can be missing or "not loaded" on the first try even though the server is connected. If a tool is missing, unknown or not loaded:

1. Load it first: use your agent's way of finding or loading tools (a tool search, listing the MCP servers' tools, or enabling the `ef-wallet` server), then call `wallet_context` again.
2. If it still fails, wait a few seconds and try once more: the server may still be starting.
3. Only if both tries fail, tell the user the `ef-wallet` MCP server is not reachable from this chat, and suggest refreshing it in the agent's MCP settings or starting a new chat (setup: `reference/pipeline/new/MCP.md` in the wallet repo). Say what error you got. Do not say the wallet is off or paused: the wallet never saw the request.
