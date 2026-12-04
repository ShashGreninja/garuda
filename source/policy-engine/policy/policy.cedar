// One permit and one named forbid per rule (D204). A payment is allowed unless a forbid
// matches; the ones that match are the reasons the engine shows and records.
//
// A forbid that errors would be skipped by Cedar, which could turn it into an allow. The
// engine treats any evaluation error as a denial before it reads the decision (policy.rs),
// and policy-engine/verify proves no request can make this policy error at all.
// `has` guards every optional attribute, so strict validation proves each access safe.
// Amounts round up and caps round down on the way in (caps.rs): rounding only ever denies.

@id("send")
permit (principal, action == Action::"send", resource);

// Only the pinned assets; never overridden.
@id("unknown-asset")
forbid (principal, action == Action::"send", resource)
unless { context.asset == "ETH" || context.asset == "USDC" || context.asset == "USDT" };

// The user's rule for addresses that aren't saved payees (D206).
@id("unsaved-blocked")
forbid (principal, action == Action::"send", resource)
when { !resource.saved && context.unsavedRule == "block" };

@id("unsaved-needs-password")
forbid (principal, action == Action::"send", resource)
when { !resource.saved && context.unsavedRule == "password" && !context.passwordVerified };

// A payee saved less than the cool-off ago (D207).
@id("payee-cooling-off")
forbid (principal, action == Action::"send", resource)
when { resource.saved && context.payeeAgeSecs < context.cooloffSecs && !context.passwordVerified };

// The user locked this wallet (D226): nothing is paid from it until the policy password
// unlocks it. Never overridden.
@id("wallet-locked")
forbid (principal, action == Action::"send", resource)
when { context.walletLocked };

// Simulated on the node, the transactions would move something the request didn't ask for:
// another recipient, another amount, an approval (D223). Never overridden.
@id("simulation-mismatch")
forbid (principal, action == Action::"send", resource)
when { context.simulation == "mismatch" };

// Each payee's own caps, per asset: going over takes the policy password.
@id("payee-tx-cap-eth")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "ETH" && resource has txCapGwei && context.amount > resource.txCapGwei };

@id("payee-weekly-cap-eth")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "ETH" && resource has weeklyCapGwei && context.weekTotal > resource.weeklyCapGwei };

@id("payee-tx-cap-usdc")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDC" && resource has usdcTxCap && context.amount > resource.usdcTxCap };

@id("payee-weekly-cap-usdc")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDC" && resource has usdcWeeklyCap && context.weekTotal > resource.usdcWeeklyCap };

@id("payee-tx-cap-usdt")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDT" && resource has usdtTxCap && context.amount > resource.usdtTxCap };

@id("payee-weekly-cap-usdt")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDT" && resource has usdtWeeklyCap && context.weekTotal > resource.usdtWeeklyCap };

// The wallet's own limits, over everything it sends this week (D205).
@id("wallet-tx-cap-eth")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "ETH" && principal has txCapGwei && context.amount > principal.txCapGwei };

@id("wallet-weekly-cap-eth")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "ETH" && principal has weeklyCapGwei && context.walletWeekTotal > principal.weeklyCapGwei };

@id("wallet-tx-cap-usdc")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDC" && principal has usdcTxCap && context.amount > principal.usdcTxCap };

@id("wallet-weekly-cap-usdc")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDC" && principal has usdcWeeklyCap && context.walletWeekTotal > principal.usdcWeeklyCap };

@id("wallet-tx-cap-usdt")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDT" && principal has usdtTxCap && context.amount > principal.usdtTxCap };

@id("wallet-weekly-cap-usdt")
forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "USDT" && principal has usdtWeeklyCap && context.walletWeekTotal > principal.usdtWeeklyCap };
