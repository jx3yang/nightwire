"""API organization grant snapshots, independent of signed-in Codex limits."""

import asyncio
import json
import os
import stat
from datetime import date, datetime
from decimal import Decimal, InvalidOperation

import aiohttp

from .state import UserError

GRANTS = "[Credit grants](https://platform.openai.com/settings/organization/billing/credit-grants)"
COSTS = "https://api.openai.com/v1/organization/costs"


def scope(manager):
    cfg = manager.config
    return str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id)


def configure(manager, now, balance, renews, clear):
    if clear:
        if balance is not None or renews is not None:
            raise UserError("Use clear_api by itself to remove the saved API grant.")
        manager.db.execute(
            "DELETE FROM api_grants WHERE owner=? AND guild=? AND channel=?", scope(manager)
        )
        return
    if balance is None and renews is None:
        return
    if balance is None or renews is None:
        raise UserError(
            f"Enter both api_balance and renews using the linked organization's {GRANTS}."
        )
    try:
        amount = Decimal(str(balance))
        renewal = date.fromisoformat(renews)
        if (
            not amount.is_finite()
            or not 0 <= amount <= 1_000_000
            or amount != amount.quantize(Decimal("0.01"))
            or renewal.isoformat() != renews
            or renewal < datetime.fromtimestamp(now).date()
        ):
            raise ValueError
    except (InvalidOperation, ValueError, TypeError):
        raise UserError(
            "Use a nonnegative USD amount with at most two decimals and a current or future YYYY-MM-DD renewal date."
        ) from None
    manager.db.execute(
        "INSERT OR REPLACE INTO api_grants(owner,guild,channel,cents,recorded,renews) VALUES(?,?,?,?,?,?)",
        (*scope(manager), int(amount * 100), now, renews),
    )


def grant(manager):
    return manager.db.execute(
        "SELECT cents,recorded,renews FROM api_grants WHERE owner=? AND guild=? AND channel=?",
        scope(manager),
    ).fetchone()


def _credential(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        info = os.fstat(f.fileno())
        if (
            not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.getuid()
            or info.st_mode & 0o077
            or info.st_size > 4096
        ):
            raise ValueError
        key = f.read(4097).decode("ascii").strip()
        if not key or not key.isprintable() or " " in key:
            raise ValueError
        return key


def _amount(response, start, end):
    # Reject partial results and buckets that include charges before the snapshot.
    if (
        response["has_more"] is not False
        or response.get("next_page")
        or not isinstance(response["data"], list)
    ):
        raise ValueError
    total = Decimal(0)
    for bucket in response["data"]:
        if not start <= bucket["start_time"] < bucket["end_time"] <= end:
            raise ValueError
        for cost in bucket["results"]:
            amount = cost["amount"]
            if amount["currency"] != "usd":
                raise ValueError
            value = Decimal(str(amount["value"]))
            if not value.is_finite() or abs(value) > 1_000_000:
                raise ValueError
            total += value
    return total


async def spend(path, start, end):
    key = await asyncio.to_thread(_credential, path)
    params = {"start_time": start, "end_time": end, "limit": 180}
    async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=10)) as client:
        async with client.get(
            COSTS, headers={"Authorization": "Bearer " + key}, params=params, allow_redirects=False
        ) as response:
            if response.status != 200:
                raise ValueError
            data = await response.json(loads=lambda s: json.loads(s, parse_float=Decimal))
            return _amount(data, start, end)


async def line(manager, now):
    row = grant(manager)
    if not row:
        return f"**API credits** · {GRANTS} · Set `/usage api_balance:… renews:YYYY-MM-DD`."
    cents, recorded, renews = row
    today = datetime.fromtimestamp(now).date()
    days = (date.fromisoformat(renews) - today).days
    if days <= 0:
        when = "due today" if days == 0 else "passed"
        return f"**API credits** · Renewal {when} ({renews}) · Check {GRANTS} and refresh `/usage`."
    amount = Decimal(cents) / 100
    label = f"${amount:,.2f} left as of <t:{recorded}:f> (manual)"
    if now > recorded:
        try:
            cost = await spend(manager.state_dir / "openai_costs_key", recorded, now)
        except FileNotFoundError:
            pass
        except (
            aiohttp.ClientError,
            OSError,
            ValueError,
            TypeError,
            KeyError,
            AttributeError,
            InvalidOperation,
        ):
            label += " · costs unavailable"
        else:
            left = max(Decimal(0), amount - max(Decimal(0), cost))
            label = f"estimated **${left:,.2f} left** · based on reported org costs since <t:{recorded}:d>"
    remaining = "tomorrow" if days == 1 else f"in {days} days"
    return f"**API credits** · {label}\nExpected renewal **{renews}** ({remaining}) · {GRANTS}"
