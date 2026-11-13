// Conditional permit only, no forbid: Cedar skips a policy that errors, so an error
// here falls through to default-deny instead of silently disabling a block.
// `if has then ... else true` (not `!has || ...`) so strict validation can prove the access safe.
// The payee's caps and the wallet's caps (D98) must all hold, unless the password overrides.
@id("send-within-caps-or-overridden")
permit (principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  ((if resource has txCapGwei then context.amountGwei <= resource.txCapGwei else true) &&
   (if resource has weeklyCapGwei then context.weekTotalGwei <= resource.weeklyCapGwei else true) &&
   (if principal has txCapGwei then context.amountGwei <= principal.txCapGwei else true) &&
   (if principal has weeklyCapGwei then context.walletWeekTotalGwei <= principal.weeklyCapGwei else true))
};
