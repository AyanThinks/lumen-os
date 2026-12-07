# init

**Status:** implemented (Phase 2 scope)

PID 1, and the only holder of the root resource. It runs the isolation self-test, enumerates PCI and sizes BARs, enables MSI-X, and derives a minimal capability set for each service. It starts the services and supervises them: crashed disk drivers are restarted and the file server gets a fresh channel. It also answers `ps`, `crash` and `poweroff` for the shell.
