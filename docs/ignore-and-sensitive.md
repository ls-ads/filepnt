# Ignore rules and sensitive files

Scans honor nested `.gitignore` rules and inherit rules from an enclosing Git checkout. Defaults always skip tool directories such as `node_modules`, `.venv`, `__pycache__` and `.gradle`, and Python environments identified by `pyvenv.cfg`. Common build-output names (`target`, `dist`, `build`, `obj`, `vendor`, `pods`, `carthage`) are skipped only inside a Git checkout or beside a project file such as `Cargo.toml`, `package.json` or `*.csproj`; elsewhere, a folder named "Build" is an ordinary folder. Rescan when changing ignore rules. The ledger retains past observations until you prune it.

Known sensitive paths such as `.env` variants, private keys (`.pem`, `.key`, `.ppk`, `.p8`), keystores, VPN profiles, Terraform state, `.htpasswd`, cloud service-account JSON, and credential configs are flagged and kept out of content extraction and organization. Explicitly request only variable names, including for dotenv files ignored by Git:

```sh
filepnt env-names ./sample .env.local
```

Names and values stay out of SQLite. When someone requests an ordinary file extract, Filepnt checks the entire available extract for common credential patterns before returning any page. A match flags the file and blocks the extract. This detection is heuristic.
