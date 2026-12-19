# Static CLI completion

`ravel completion <bash|elvish|fish|powershell|zsh>` emits only the selected
shell script. It uses the executable's actual Clap command tree, including
the enabled optional command families, and does not need a working repository.
It does not read working-tree names, call the generated script, or modify a
shell profile. Generate it from the same binary/profile you install.

The qualification checks generation for all five shells, optional command
visibility in core and full Bash output, a real nested Bash command and
option completion, and the 1 MiB main-stack smoke. Zsh syntax was checked
separately; these tests do not claim interactive coverage of every shell.
It uses [Clap's static generators](https://docs.rs/clap_complete/4.6.9/clap_complete/aot/),
not the experimental dynamic completion interface.
