# Local deployment follow and rollback

An ordinary `deploy rollback` removes that site's automatic follow rule in the same transaction as selecting the prior verified artifact. Queued or later successful Runs cannot override it. Use `deploy follow --expect GENERATION ...` to explicitly re-arm against the observed desired generation; only newer Runs qualify. Coherent Project rollout retains its separate pause-and-rearm contract.
