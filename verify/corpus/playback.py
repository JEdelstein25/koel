"""Section #5 starter: streaming, ranges and downloads. #33 adds redirects, transcodes and signed URLs."""

from parity import Case

PLAY = "/play/{{song.file.full}}"
AUDIO = {"t": "{{audio.admin}}"}

CASES = [
    Case(PLAY, query=AUDIO, compare="bytes", name="stream whole file"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=0-1"}, compare="bytes", name="stream Safari probe range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=1000-2999"}, compare="bytes", name="stream mid range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=99999999-"}, compare="bytes", name="stream range past end"),
    Case(PLAY, auth=None, compare="status", name="stream without a token"),
    Case(PLAY, query={"t": "{{token.admin}}"}, compare="status", name="stream with an api token"),
    Case("/download/songs", query={"songs[]": "{{song.file.full}}", **AUDIO}, compare="bytes",
         name="download one song"),
    Case("/play/{{song.file.full}}/1/128", query=AUDIO, compare="probe", name="transcode to 128k"),
]
