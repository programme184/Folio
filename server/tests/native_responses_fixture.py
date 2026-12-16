"""Test-only loopback Responses model stub; never a live-model parity oracle.

SSE envelope fields follow the official Responses streaming reference:
https://developers.openai.com/api/reference/resources/responses/streaming-events
Only synthetic input/credentials may be sent to this disposable fixture.
"""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading

REPLY = "Native fork protocol fixture reply."
KEY = "native-protocol-fixture"


class ResponsesFixture:
    def __init__(self, *, key=KEY, gate=None, responder=None, catalog=None, stream_pause=None):
        self.requests = []
        self.request_headers = []
        self.entered = threading.Event()
        self.gate = gate
        self.catalog_requests = []
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def do_GET(self):
                if catalog is None or self.path != '/v1/models':
                    self.send_error(404)
                    return
                authenticated = self.headers.get('Authorization') == 'Bearer ' + key
                owner.catalog_requests.append(authenticated)
                if not authenticated:
                    self.send_error(401)
                    return
                body = json.dumps(catalog).encode()
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                if self.path != "/v1/responses" or self.headers.get("Authorization") != "Bearer " + key:
                    self.send_error(403)
                    return
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= 16 * 1024 * 1024 or self.headers.get("Content-Encoding"):
                    self.send_error(415)
                    return
                request = json.loads(self.rfile.read(length))
                owner.requests.append(request)
                owner.request_headers.append({name:self.headers.get(name) for name in ('version','OpenAI-Organization','OpenAI-Project')})
                owner.entered.set()
                if owner.gate is not None and not owner.gate.wait(timeout=15):
                    self.send_error(504)
                    return
                number = len(owner.requests)
                message_id, response_id = f"msg_fixture_{number}", f"resp_fixture_{number}"
                part = {"type": "output_text", "text": REPLY, "annotations": [], "logprobs": []}
                message = {"id": message_id, "type": "message", "role": "assistant", "status": "completed", "phase": "final_answer", "content": [part]}
                response = {"id": response_id, "object": "response", "created_at": 1, "model": request.get("model", "gpt-5.5"), "status": "completed", "output": [message],
                            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2, "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}}}
                frames = [
                    {"type": "response.created", "response": {**response, "status": "in_progress", "output": [], "usage": None}},
                    {"type": "response.output_item.added", "output_index": 0, "item": {**message, "status": "in_progress", "content": []}},
                    {"type": "response.content_part.added", "item_id": message_id, "output_index": 0, "content_index": 0, "part": {**part, "text": ""}},
                    {"type": "response.output_text.delta", "item_id": message_id, "output_index": 0, "content_index": 0, "delta": REPLY, "logprobs": []},
                    {"type": "response.output_text.done", "item_id": message_id, "output_index": 0, "content_index": 0, "text": REPLY, "logprobs": []},
                    {"type": "response.content_part.done", "item_id": message_id, "output_index": 0, "content_index": 0, "part": part},
                    {"type": "response.output_item.done", "output_index": 0, "item": message},
                    {"type": "response.completed", "response": response},
                ]
                if responder is not None:
                    frames = responder(request, number)
                    if isinstance(frames, tuple):
                        status, payload = frames
                        body = json.dumps(payload).encode()
                        self.send_response(status)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(body)))
                        self.end_headers()
                        try:
                            self.wfile.write(body)
                        except (BrokenPipeError, ConnectionResetError):
                            pass
                        return
                encoded = [("event: " + frame["type"] + "\ndata: " + json.dumps({**frame, "sequence_number": index}) + "\n\n").encode() for index, frame in enumerate(frames, 1)]
                body = b"".join(encoded)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                try:
                    if stream_pause is not None and number == 1:
                        frame_count, release = stream_pause
                        self.wfile.write(b"".join(encoded[:frame_count]))
                        self.wfile.flush()
                        if release.wait(timeout=15):
                            self.wfile.write(b"".join(encoded[frame_count:]))
                    else:
                        self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    @property
    def url(self):
        return f"http://127.0.0.1:{self.server.server_port}/v1"

    def __exit__(self, *_args):
        if self.gate is not None:
            self.gate.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)
