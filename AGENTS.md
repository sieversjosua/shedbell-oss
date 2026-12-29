# Shedbell

Use [sieversjosua/shedbell-oss](https://github.com/sieversjosua/shedbell-oss)
as the source of truth for development, pull requests and releases, including
TestFlight. Start new work from `origin/main` or the relevant public PR branch.
Keep local work local until asked to publish it.

Port older private changes onto a public branch with their tests and docs.
Never merge or push private history into the public repository. Before publishing,
review the full diff and PR text for credentials, signing material, personal data
and internal files, then run the relevant checks on the public branch.

Run the iOS tests with `scripts/test-ios.sh`, not a script of your own: it uses one simulator and
queues behind other worktrees, so parallel runs do not slow each other into timeouts.
