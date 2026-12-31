"""Offer an ephemeral host key on loopback. No sign-in should be attempted."""

import asyncio
import sys

import asyncssh


class Server(asyncssh.SSHServer):
    signed_in = False

    def begin_auth(self, username):
        Server.signed_in = True
        return True


async def main():
    host = asyncssh.generate_private_key("ssh-ed25519")
    async with asyncssh.listen(
        "127.0.0.1", 0, server_factory=Server, server_host_keys=[host]
    ) as server:
        port = server.get_port()
        print(port, host.get_fingerprint("sha256"), flush=True)
        await asyncio.to_thread(sys.stdin.readline)
        assert not Server.signed_in, "SSH user authentication attempted during review"


if __name__ == "__main__":
    asyncio.run(main())
