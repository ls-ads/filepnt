# Protect documents from a managing harness

Run `filepnt folder private DIRECTORY` on the folder you want to protect. It creates a `.filepnt-private` directory without opening a database. The marker applies to that folder and its descendants, including when an inventory is opened from a parent folder.

```powershell
filepnt folder private ./sample
filepnt index ./sample
filepnt file annotate ./sample --model local
filepnt folder public ./sample
```

Direct CLI and MCP reads are blocked for protected documents, and `--model caller` returns only `{"status":"private"}` for them. Annotations of private files are stored in `.filepnt-private/annotations.sqlite3` inside the protected folder, not in the shared inventory database, so permissions on that folder also cover what a model derived from it. `filepnt folder public DIRECTORY` removes the marker after you type the folder's name in a terminal, moving those annotations into the shared database.

PDFs and images in private folders are converted only by executables you register, never by whatever `pdftotext` or `tesseract` is first on `PATH`:

```powershell
filepnt config set pdftotext --path "C:\Program Files\poppler\bin\pdftotext.exe"
```

Private profiles, converters and folder allowances are honored only from the `config.ini` in the folder the operating system reports for the user. A process started with `FILEPNT_HOME`, `APPDATA`, `HOME` or `XDG_CONFIG_HOME` pointing elsewhere can use public profiles but cannot read private documents. `filepnt mcp` reads folder allowances from the operating system's file whatever those variables say, and when it refuses a power it names that file. `filepnt model list` reports `trusted_registry`.

Treat the MCP server as the security boundary. Start it from your MCP host's configuration and give the harness no shell access to the same user account: a program that can run arbitrary commands as you can read the files directly, whatever Filepnt does. Use operating-system permissions to restrict direct access to private folders and to any env file a model profile reads. Filepnt still exposes inventory metadata such as filenames and timestamps.
