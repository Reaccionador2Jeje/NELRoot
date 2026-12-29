# Persistent Linux sessions

Use the Linux build with delegated subordinate UIDs and GIDs, uidmap and user namespaces. NAT also needs slirp4netns with API socket support. Isolated networking is the default. Host networking shares the host network namespace. NAT creates a separate network namespace for each invocation and publishes ports only on IPv4 localhost.

## Serve a dedicated directory

With a Debian environment named debian and Python 3 installed, run the following as your normal user.

```sh
nelroot env config debian --network nat
nelroot env exec debian sh -c 'mkdir -p /srv/www && echo OK > /srv/www/health.txt'
nelroot env ports debian --session web --clear --add 8080:8000/tcp
nelroot env start debian web python3 -m http.server 8000 --bind 0.0.0.0 --directory /srv/www
nelroot env status debian web
curl --retry 5 --retry-connrefused --fail http://127.0.0.1:8080/health.txt
nelroot env logs debian web
nelroot env stop debian web
```

A running process can take time to listen. Check the health file before relying on the service. Each session uses its own NAT helper. Foreground exec commands do not publish session ports. Stop active sessions before editing port rules. Use different host ports for concurrent sessions. Use `nelroot env ports debian --session web --inherit` to restore environment defaults. If a host port is occupied, inspect `ss -lntup 'sport = :8080'` or select another port.

## Lifecycle

- `nelroot env sessions debian` lists saved sessions. Use `nelroot env restart debian web` to rerun the saved command.
- `nelroot env autostart debian web on` marks a command for recovery. Review `nelroot env autostart-list` before invoking `nelroot env recover`. No boot service is installed.
- `nelroot env stop-all debian` asks each active supervisor to stop its guest. A grace period precedes forced termination.
- `nelroot env cleanup debian` clears stale PID and stop markers in unlocked sessions, preserving commands, logs and autostart flags. It never kills processes by saved PID. Check old listeners separately after upgrading.

The network settings and resource limits apply at launch. Changes do not reconfigure running guests. Use trusted images and commands. Restrict served content to the intended directory.
