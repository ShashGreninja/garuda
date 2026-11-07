// Conditional permit only, no forbid: Cedar skips a policy that errors, so an error
// here falls through to default-deny instead of silently disabling a block.
// `if has then ... else true` (not `!has || ...`) so strict validation can prove the access safe.
@id("send-within-caps-or-overridden")
permit (principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  ((if resource has txCapGwei then context.amountGwei <= resource.txCapGwei else true) &&
   (if resource has weeklyCapGwei then context.weekTotalGwei <= resource.weeklyCapGwei else true))
};
