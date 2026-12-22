"""Forward a Wayland socket, but refuse clipboard monitors while CUT exists.

usage: wlproxy.py UPSTREAM NAME CUT
"""
import os
import select
import socket
import sys

upstream, name, cut = sys.argv[1:]
runtime = os.environ['XDG_RUNTIME_DIR']
server = socket.socket(socket.AF_UNIX)
server.bind(os.path.join(runtime, name))
server.listen()
peers = {}
monitors = set()


def drop(sock):
    peer = peers.pop(sock)
    del peers[peer]
    monitors.difference_update((sock, peer))
    sock.close()
    peer.close()


while True:
    if os.path.exists(cut):
        while monitors:
            drop(next(iter(monitors)))
    for sock in select.select([server, *peers], [], [], 0.05)[0]:
        if sock is server:
            client = server.accept()[0]
            target = socket.socket(socket.AF_UNIX)
            target.connect(os.path.join(runtime, upstream))
            peers[client] = target
            peers[target] = client
            continue
        if sock not in peers:
            continue
        try:
            data, fds, _, _ = socket.recv_fds(sock, 65536, 28)
            if data:
                socket.send_fds(peers[sock], [data], fds)
        except OSError:
            data, fds = b'', []
        for fd in fds:
            os.close(fd)
        if not data:
            drop(sock)
        # wl_registry.bind carries the interface name. Events also name every
        # global, so mark a connection only for data sent by the client.
        elif sock.getpeername() == '' and b'data_control_manager_v1' in data:
            monitors.add(sock)
