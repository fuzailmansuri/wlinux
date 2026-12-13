"""An SSH server that takes one password, for tests/userland.rs (a real sshd
cannot check passwords without root). Usage: password_sshd.py HOSTKEY USER PASSWORD
Prints its port, then serves connections one at a time until killed."""
import socket
import sys
import warnings

warnings.filterwarnings("ignore")
import paramiko  # noqa: E402


class Server(paramiko.ServerInterface):
    def get_allowed_auths(self, username):
        return "password"

    def check_auth_password(self, username, password):
        ok = (username, password) == (sys.argv[2], sys.argv[3])
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def check_channel_request(self, kind, chanid):
        return paramiko.OPEN_SUCCEEDED

    def check_channel_exec_request(self, channel, command):
        channel.send(b"ran: " + command + b"\n")
        channel.send_exit_status(7)
        channel.close()
        return True


key = paramiko.Ed25519Key(filename=sys.argv[1])
listener = socket.create_server(("127.0.0.1", 0))
print(listener.getsockname()[1], flush=True)
while True:
    transport = paramiko.Transport(listener.accept()[0])
    transport.add_server_key(key)
    try:
        transport.start_server(server=Server())
        transport.join()
    except (paramiko.SSHException, EOFError):
        pass
