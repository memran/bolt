# Hot Reload

`bolt dev` watches the project and restarts the server on changes.

For daemonized production runs, `bolt reload` performs the same practical action by stopping and starting the background server again.

Current watch coverage:

- Lua app files
- templates
- config files

In-process route/template reload is still an evolution path; the current MVP favors a stable process restart loop.
