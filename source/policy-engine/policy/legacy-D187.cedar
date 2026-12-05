// The policy before D204, kept unchanged: policy-engine/verify proves the current policy is
// never looser than this one. Not compiled into the engine.
// Conditional permit only, no forbid: Cedar skips a policy that errors, so an error
// here falls through to default-deny instead of silently disabling a block.
// `if has then ... else true` (not `!has || ...`) so strict validation can prove the access safe.
// Each asset is checked against its own caps (D187); an asset with no rule here is denied.
@id("send-within-caps-or-overridden")
permit (principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  (context.asset == "ETH" &&
   (if resource has txCapGwei then context.amount <= resource.txCapGwei else true) &&
   (if resource has weeklyCapGwei then context.weekTotal <= resource.weeklyCapGwei else true)) ||
  (context.asset == "USDC" &&
   (if resource has usdcTxCap then context.amount <= resource.usdcTxCap else true) &&
   (if resource has usdcWeeklyCap then context.weekTotal <= resource.usdcWeeklyCap else true)) ||
  (context.asset == "USDT" &&
   (if resource has usdtTxCap then context.amount <= resource.usdtTxCap else true) &&
   (if resource has usdtWeeklyCap then context.weekTotal <= resource.usdtWeeklyCap else true))
};
