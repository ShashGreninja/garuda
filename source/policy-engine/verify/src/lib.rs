//! Proofs about the engine's Cedar policy (policy-engine D208), with Cedar's symbolic compiler
//! (SymCC) and the cvc5 SMT solver. Offline, dev and CI only; nothing here runs in the engine.
//!
//! A property is itself a small Cedar policy set: "every request ours allows, this allows too"
//! is SymCC's `implies` check, over every request the schema admits (all principals, payees,
//! amounts, totals, assets and rules), not a sample. A failed proof returns the request that
//! breaks it.

use std::path::PathBuf;
use std::str::FromStr;

use cedar_policy::{PolicySet, RequestEnv, Schema};
use cedar_policy_symcc::solver::LocalSolver;
use cedar_policy_symcc::{
    CedarSymCompiler, CompiledPolicy, CompiledPolicySet, CompiledSchema, Env,
};

/// The engine's policy files, read from the source tree the engine compiles them in from.
pub fn policy_file(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../policy")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn schema() -> Schema {
    Schema::from_cedarschema_str(&policy_file("schema.cedarschema"))
        .expect("the engine's schema parses")
        .0
}

pub fn policies(src: &str) -> PolicySet {
    PolicySet::from_str(src).expect("the policy parses")
}

/// Whether cvc5 can be started: `$CVC5`, else `cvc5` on PATH.
pub fn solver_available() -> bool {
    LocalSolver::cvc5().is_ok()
        && std::process::Command::new(std::env::var("CVC5").unwrap_or_else(|_| "cvc5".into()))
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
}

/// The schema's one request environment: Wallet sends to Payee.
pub fn send_env(schema: &Schema) -> RequestEnv {
    let mut envs = schema.request_envs();
    let env = envs.next().expect("the schema has an action");
    assert!(
        envs.next().is_none(),
        "the schema has more than the send action"
    );
    env
}

/// `None` when every request `ours` allows is allowed by `property`; else the counterexample.
pub async fn implies(ours: &PolicySet, property: &PolicySet) -> Option<Env> {
    let schema = schema();
    let compiled = CompiledSchema::new(&schema).expect("the schema compiles for SymCC");
    let env = send_env(&schema);
    let a = CompiledPolicySet::compile(ours, &env, &compiled).expect("our policy compiles");
    let b = CompiledPolicySet::compile(property, &env, &compiled).expect("the property compiles");
    let mut symcc = CedarSymCompiler::new(LocalSolver::cvc5().expect("cvc5")).expect("SymCC");
    symcc
        .check_implies_with_counterexample_opt(&a, &b)
        .await
        .expect("the solver answers")
}

/// `None` when no request the schema admits makes `policy` error; else the counterexample.
pub async fn never_errors(set: &PolicySet) -> Vec<(String, Env)> {
    let schema = schema();
    let compiled = CompiledSchema::new(&schema).expect("the schema compiles for SymCC");
    let env = send_env(&schema);
    let mut symcc = CedarSymCompiler::new(LocalSolver::cvc5().expect("cvc5")).expect("SymCC");
    let mut out = Vec::new();
    for p in set.policies() {
        let c = CompiledPolicy::compile(p, &env, &compiled).expect("the rule compiles");
        if let Some(cex) = symcc
            .check_never_errors_with_counterexample_opt(&c)
            .await
            .expect("the solver answers")
        {
            out.push((p.annotation("id").unwrap_or("?").to_string(), cex));
        }
    }
    out
}

/// Whether `set` denies every request (a policy that allows nothing would pass every
/// "never allows" proof, so each proof is paired with this check).
pub async fn always_denies(set: &PolicySet) -> bool {
    let schema = schema();
    let compiled = CompiledSchema::new(&schema).expect("the schema compiles for SymCC");
    let env = send_env(&schema);
    let c = CompiledPolicySet::compile(set, &env, &compiled).expect("the policy compiles");
    let mut symcc = CedarSymCompiler::new(LocalSolver::cvc5().expect("cvc5")).expect("SymCC");
    symcc
        .check_always_denies_opt(&c)
        .await
        .expect("the solver answers")
}
