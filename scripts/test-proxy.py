"""Terminate TLS in one of the privacy test's server namespaces."""

import asyncio
import ssl
import sys


async def copy(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    finally:
        writer.close()


async def proxy(reader, writer):
    upstream, downstream = await asyncio.open_connection("127.0.0.1", 8080)
    await asyncio.gather(copy(reader, downstream), copy(upstream, writer))


async def main(host, cert, key):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server = await asyncio.start_server(proxy, host, 8443, ssl=context)
    async with server:
        await server.serve_forever()


asyncio.run(main(*sys.argv[1:]))
