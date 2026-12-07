# lumen-ui

**Status:** partial

The toolkit Lumen apps are built on. It provides:
- `Window`: the Prism surface lifecycle (create, resize, commit, close) and theme updates
- shell services: notifications, the clipboard, launch requests and settings
- a small widget set: buttons, toggles, list rows, text fields, sidebar
- `Fs`: a client for the file server, with chunked reads and writes

Painting uses the same Liquid Glass tokens and Inter atlases as the shell, so apps follow the theme and accent automatically.

Not yet done: a layout engine, widget focus traversal (apps handle keys themselves), mouse input for clients (Prism does not forward pointer events to apps yet), and accessibility metadata.
