"""One bounded launch request for each temporary WebEngine process."""

from dataclasses import dataclass
import json
import re

from PyQt6.QtCore import QUrl


MAX_URL_BYTES = 8192
MAX_FRAME_BYTES = 12_288
_ORIGIN_FLAGS = (
    QUrl.UrlFormattingOption.RemovePath
    | QUrl.UrlFormattingOption.RemoveQuery
    | QUrl.UrlFormattingOption.RemoveFragment
)


def origin(url: QUrl) -> str | None:
    """Compare the same parsed URLs that the engine receives, including ports."""
    if (not url.isValid() or url.scheme() != "https" or not url.host()
            or "@" in url.authority() or url.port(443) == 0):
        return None
    value = QUrl(url)
    if value.port() == 443:
        value.setPort(-1)
    # Display ASCII (ACE) domain names in trusted chrome, including for IDNs.
    return bytes(value.toEncoded(_ORIGIN_FLAGS)).decode("ascii")


@dataclass(frozen=True, repr=False)
class Preferences:
    languages: tuple[str, ...] = ()
    user_agent: str | None = None
    dnt: bool = False
    gpc: bool = False

    @classmethod
    def parse(cls, values):
        if (not isinstance(values, dict)
                or set(values) != {"version", "languages", "user_agent", "dnt", "gpc"}
                or type(values["version"]) is not int or values["version"] != 1
                or type(values["dnt"]) is not bool or type(values["gpc"]) is not bool):
            raise ValueError("Invalid call preferences")
        languages = values["languages"]
        if (not isinstance(languages, list) or not 1 <= len(languages) <= 8
                or any(not isinstance(tag, str) or len(tag) > 32 or not re.fullmatch(
                    r"[a-zA-Z]{2,8}(?:-[a-zA-Z0-9]{1,8})*", tag) for tag in languages)
                or len({tag.lower() for tag in languages}) != len(languages)):
            raise ValueError("Invalid language list")
        agent = values["user_agent"]
        if agent is not None and (not isinstance(agent, str) or not 1 <= len(agent) <= 256
                                  or not agent.isascii() or not agent.isprintable()):
            raise ValueError("Invalid user agent")
        return cls(tuple(languages), agent, values["dnt"], values["gpc"])


def _unique_fields(pairs):
    values = dict(pairs)
    if len(values) != len(pairs):
        raise ValueError("Duplicate launch field")
    return values


class LaunchPipe:
    """One UTF-8 [URL, preferences] frame, then only show-panel bytes or EOF."""

    def __init__(self):
        self._data = bytearray()
        self.started = False
        self.show_permissions = False

    def feed(self, chunk: bytes) -> tuple[QUrl, Preferences] | None:
        if not chunk or len(chunk) > MAX_FRAME_BYTES + 2:
            raise ValueError("Invalid launch frame")
        # A read may coalesce the end of the launch and multiple button
        # presses. No additional settings, navigation or grant can follow.
        if self.started:
            self._controls(chunk)
            return None
        data, end, controls = chunk.partition(b"\n")
        if len(self._data) + len(data) > MAX_FRAME_BYTES:
            raise ValueError("Oversized URL")
        self._data.extend(data)
        if not end:
            return None
        self._controls(controls)
        try:
            packet = json.loads(self._data.decode("utf-8", "strict"),
                                object_pairs_hook=_unique_fields)
        except RecursionError:
            raise ValueError("Invalid launch frame") from None
        finally:
            self._data.clear()
        if not isinstance(packet, list) or len(packet) != 2:
            raise ValueError("Invalid launch frame")
        value, raw = packet
        preferences = Preferences.parse(raw)
        if (not isinstance(value, str) or len(value.encode("utf-8")) > MAX_URL_BYTES
                or any(c.isspace() or not c.isprintable() or c == "\\" for c in value)):
            raise ValueError("Ambiguous URL")
        url = QUrl(value, QUrl.ParsingMode.StrictMode)
        if not origin(url):
            raise ValueError("HTTPS origin required")
        self.started = True
        return url, preferences

    def _controls(self, chunk):
        if chunk.strip(b"?"):
            raise ValueError("Unexpected launch command")
        self.show_permissions = bool(chunk)
