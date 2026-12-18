"""On-demand loopback previews for HTML linked in Discord answers."""

import asyncio
import mimetypes
import secrets
from pathlib import Path

from aiohttp import web

from .exports import _HTML, _MEDIA, permitted, regular_file
from .state import UserError

_ASSETS = _MEDIA | {"css", "js", "svg", "ico", "woff", "woff2", "m4v", "vtt"}
_HEADERS = {
    "Cache-Control": "no-store",
    "Referrer-Policy": "no-referrer",
    "X-Content-Type-Options": "nosniff",
    "Content-Security-Policy": (
        "sandbox allow-scripts; default-src 'none'; base-uri 'none'; frame-ancestors 'none'; "
        "script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; "
        "img-src 'self' data:; font-src 'self' data:; media-src 'self' data: blob:"
    ),
}


def _size(path):
    with regular_file(path) as (_, info):
        return info.st_size


class Previews:
    def __init__(self, thread):
        self.thread = thread
        self.runner = None
        self.lock = asyncio.Lock()
        self.pages = {}

    async def link(self, tid, root, path):
        if path.suffix[1:].lower() not in _HTML or not permitted(path, root):
            raise OSError
        size = await asyncio.to_thread(_size, path)
        async with self.lock:
            if self.thread(tid)["cwd"] != str(root):
                raise UserError("Thread changed.")
            if self.runner is None:
                app = web.Application()
                app.router.add_get("/{key}/{asset:.*}", self.serve)
                runner = web.AppRunner(app, access_log=None, shutdown_timeout=2)
                await runner.setup()
                try:
                    await web.TCPSite(runner, "127.0.0.1", 0).start()
                except BaseException:
                    await runner.cleanup()
                    raise
                self.host = f"127.0.0.1:{runner.addresses[0][1]}"
                self.runner = runner
            key = secrets.token_urlsafe(24)
            self.pages[key] = tid, root, path
            return f"http://{self.host}/{key}/", size

    async def serve(self, request):
        page = self.pages.get(request.match_info["key"])
        if not page or request.host != self.host:
            raise web.HTTPNotFound()
        tid, root, path = page
        asset = request.match_info["asset"]
        if asset:
            relative = Path(asset)
            if (
                relative.is_absolute()
                or relative.suffix[1:].lower() not in _ASSETS
                or any(part.startswith(".") for part in relative.parts)
            ):
                raise web.HTTPNotFound()
            path = path.parent / relative
        try:
            if self.thread(tid)["cwd"] != str(root):
                raise web.HTTPNotFound()
            with regular_file(path) as (stream, info):
                size = info.st_size
                start, end = 0, size
                partial = request.method == "GET" and "Range" in request.headers
                if partial:
                    try:
                        start, end, _ = request.http_range.indices(size)
                        if start >= end or request.headers["Range"].lower() == "bytes=-0":
                            raise ValueError
                    except ValueError:
                        raise web.HTTPRequestRangeNotSatisfiable(
                            headers={"Content-Range": f"bytes */{size}"}
                        ) from None
                response = web.StreamResponse(status=206 if partial else 200, headers=_HEADERS)
                response.headers["Accept-Ranges"] = "bytes"
                if partial:
                    response.headers["Content-Range"] = f"bytes {start}-{end - 1}/{size}"
                response.content_type = (
                    mimetypes.guess_type(path.name)[0] or "application/octet-stream"
                )
                response.content_length = end - start
                await response.prepare(request)
                if request.method != "HEAD":
                    stream.seek(start)
                    remaining = end - start
                    while remaining:
                        data = await asyncio.to_thread(stream.read, min(remaining, 65536))
                        if not data:
                            response.force_close()
                            break
                        await response.write(data)
                        remaining -= len(data)
                return response
        except (OSError, ValueError, UserError):
            raise web.HTTPNotFound() from None

    def revoke(self, tid):
        for key, page in list(self.pages.items()):
            if page[0] == tid:
                del self.pages[key]

    async def close(self):
        async with self.lock:
            self.pages.clear()
            if self.runner:
                await self.runner.cleanup()
                self.runner = None
