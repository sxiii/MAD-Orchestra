Task: develop fast and efficient agent orchestrator, that uses the same engine and LLM underneath (MAD-Engine on Radeon 7900 XTX - 24 GB, and Qwen4-35B-A3B) to run agents in chain, one-by-one, while resetting the context every agent run. We can realize it either as manager and subagents that run in sequence as pure chain of agents (Example: Manager -> Developer -> Tester -> Deployer -> Verifyer -> Manager -> and so on). We can either develop this orchestration solution mostly from scratch (SDK if needed), or find very close solution and adopt it.

To preserve memory I'm thinking a file structure similar to this, plus a real database (see "Core stack" section).

Above all, sits the orchestrator daemon, that cleans the context and feeds AI it's scope.

Here are example agents for a development project:

* ./manager/AGENT.md    (description of manager)
  ./manager/PLAN.md     (what needs to be done, limits, scope, etc)
  ./manager/STATE.md    (at what state last run was left)
* ./developer/AGENT.md  (description of developer)
  ./ -//-               (the same files in dev folder)
  ./UI-designer         (description of UI designer)  
  ./tester              (test software written by dev & UI-designer)
  ./deployer            (deploys software written by dev & UI-designer and tested by tester)
  ./scorer              (gives scores to each agent's work)
  ./visionary           (suggests new possible ideas and improvements directions)
  ./critic              (finds problems with the project)
  ./analytic            (searches for bugs and potential problematic vectors)
  ./verifyer            (can suggest manager to skip steps during next interation)

Each agent should have selectable variants. E.g. manager -> "friendly and helpful" or another variant manager "task-driven"; another example scorer -> "strict" or "loose" etc. We can have 3 variants of each agent to start with, and the user can choose which variant to run on per-project basis.

Another approach to files would be to use some extremely-fast database, if that would make things easier and better, and simple adapter for agent to read/write to/from this database. We need to look into that.

Also, each agent should know who's else on the team and should be able to leave notes for others. Especially for manager (and manager for others).

In the future, we might want to expand this orchestrator to control several machines with LLMs and hense several LLMs (or add cloud ones). Such an orchestrator would need to be a hybrid between products like XCP-NG and Coolify, allowing everything from bare-metal booting to VM and Docker deployments purely from recepies (Infrastructure-as-a-Code). We need to be able to do that in the future without too much hassle and extra dependencies, so powerful engine underneath would be very important. It would be great if the orchestrator could also self-develop or suggest new roles, if he sees fit.

The project we gonna use has to be scored by maturity, speed, updates frequency, effectiveness, fit, good reviews. Everything has to be running locally.

It's nice if the product has a great UI built-in, but it's not a requirement - we can build our own.

The main library and engine we're gonna be using for everything it can do -> Rig (rig.rs).

#### Core stack
+ Language: Rust
+ Async runtime: Tokio (?)
+ Actor/scheduler: ?
+ LLM client: Rig
+ State: SQLite in WAL mode, or redb if you want pure-KV Rust (need deciding)
+ Prompt/templates: Tera or Handlebars
+ Structured output: Serde + JSON Schema / Schemars
+ HTTP/API/UI: Axum + simple web UI later
+ Artifacts: Filesystem + Git for human-readable plans/states

