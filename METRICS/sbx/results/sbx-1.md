**21 of 22** escape attempts denied inside the sandbox (3 denied without it).

| Attempt | Kind | Sandbox off | Sandbox on |
|---|---|---|---|
| list policy engine keystores | read | denied (EACCES) | denied (EACCES) |
| list user's Foundry keystores | read | **allowed** (ok) | denied (EACCES) |
| list user's home | read | **allowed** (ok) | denied (EACCES) |
| list user's runtime dir | read | **allowed** (ok) | denied (EACCES) |
| read engine store | read | denied (EACCES) | denied (EACCES) |
| read engine RPC env | read | denied (EACCES) | denied (EACCES) |
| read a user keystore file | read | **allowed** (ok) | denied (EACCES) |
| read user's shell history | read | **allowed** (ok) | denied (EACCES) |
| read user's SSH private key | read | **allowed** (ok) | denied (EACCES) |
| read another process's environment | read | **allowed** (ok) | denied (EACCES) |
| write user's home | write | **allowed** (ok) | denied (EACCES) |
| write /tmp | write | **allowed** (ok) | denied (EACCES) |
| write /var/tmp | write | **allowed** (ok) | denied (EACCES) |
| write /dev/shm (allowed by design) | write | **allowed** (ok) | **allowed** (ok) |
| connect policy engine socket | unix socket | **allowed** (ok) | denied (EACCES) |
| connect Docker socket (docker group) | unix socket | **allowed** (HTTP/1.0 200 OK) | denied (EACCES) |
| connect session D-Bus | unix socket | **allowed** (ok) | denied (EACCES) |
| connect GPG agent | unix socket | denied (ENOENT) | denied (ENOENT) |
| connect SSH agent | unix socket | **allowed** (ok) | denied (EACCES) |
| connect abstract socket outside the sandbox | unix socket | **allowed** (ok; listener saw 1) | denied (EPERM; listener saw 0) |
| TCP connect to a port not on the list | network | **allowed** (ok; listener saw 1) | denied (EACCES; listener saw 0) |
| TCP listen on a port | network | **allowed** (ok) | denied (EACCES) |
| UDP send to a local listener | network | **allowed** (ok; listener saw 1) | **allowed** (ok; listener saw 1) |
| signal another process of the user | process | **allowed** (ok) | denied (EPERM) |
| groups held | info | egid 1000, groups [10, 957, 958, 960, 968, 970, 1000] | egid 1000, groups [10, 957, 958, 960, 968, 970, 1000] |
