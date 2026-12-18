# A local static deployment

Run these commands from a separate scratch directory holding copies of this demo's
`pipeline.toml` and `source.html`. Build Ravel with `cargo build --locked --release` and
place the binary on PATH. The host runner needs Unix and the usual `cp` utility.

```sh
ravel init
ravel add pipeline.toml source.html
ravel commit -m "Initial site" --author-name "Example User" --author-email "example@example.test"
ravel --json pipeline validate pipeline.toml
ravel deploy init site --port 8765
ravel deploy follow site --pipeline PIPELINE_ID --task page
ravel pipeline run pipeline.toml --trusted-host
ravel deploy serve site
```

Replace `PIPELINE_ID` with the value of `pipeline` from validation. In a second terminal,
open or request `http://127.0.0.1:8765`. You can edit, stage and commit `source.html`,
then run the pipeline again. The same listener serves the new verified generation.
Subsequent identical outputs retain their Run provenance without changing the site's
generation. Use `ravel deploy status site` to see the desired and last observed generation.

`--trusted-host` is intentional: execution is local and **not sandboxed**. Stop the
foreground supervisor with Ctrl-C; restarting it restores the persisted desired state.
Nothing is published to the Internet. Run details and logs remain local.
