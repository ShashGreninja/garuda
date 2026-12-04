# CaMeL architecture

The assistant uses two model roles. The planner, called the P-LLM, reads the user's request and wallet context. Before the request reaches it, the pipeline checks for recognized secrets and replaces addresses with placeholders. The planner can reply to the user or write a short program describing the requested actions. It does not see the contents of files, web pages or pasted text.

An interpreter checks and runs that program in a separate process. When it needs information from a file or page, a second model, the Q-LLM, reads the prepared content and returns the fields the planner requested. The content is checked for prompt injection first. The pipeline then checks addresses and amounts against the source and records where each value came from. The program cannot branch on values taken from external content.

Before a request reaches the policy engine, the release gate checks its fields. Depending on the field, it may reject a value from an external source or ask the user to confirm it. It also checks relevant values against what the user typed. The terminal wallet or the browser extension's native host then passes the validated request to the engine. The engine applies its policies and shows an approval card. It signs in its own process after the user approves with the keystore password.

The checks are not foolproof. Secret and injection detection can miss content, and some checks rely on matching text rather than understanding its meaning. A remote Q-LLM also receives document text, and the interpreter shares the pipeline's sandbox.

**Diagram idea:** Show how a request moves from the user through the planner, interpreter and release gate to the policy engine. Add the Q-LLM and external content beside the interpreter, and mark where signing happens.
