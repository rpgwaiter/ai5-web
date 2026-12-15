#!/usr/bin/env python3
"""
Simple HTTP server for YU-NO Web Engine frontend.
Serves frontend/ and wasm/ directories with correct MIME types.
"""

import http.server
import socketserver
import os
import sys
from pathlib import Path

PORT = 8081
ROOT = Path(__file__).parent

class CustomHTTPRequestHandler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(ROOT), **kwargs)
    
    def end_headers(self):
        # Add CORS headers for WASM loading
        self.send_header('Access-Control-Allow-Origin', '*')
        self.send_header('Cross-Origin-Embedder-Policy', 'require-corp')
        self.send_header('Cross-Origin-Opener-Policy', 'same-origin')
        super().end_headers()

def run_server():
    with socketserver.TCPServer(("", PORT), CustomHTTPRequestHandler) as httpd:
        print(f"YU-NO Web Engine server running at http://localhost:{PORT}/")
        print(f"Frontend: http://localhost:{PORT}/frontend/")
        print(f"WASM: http://localhost:{PORT}/wasm/")
        print("Press Ctrl+C to stop")
        try:
            httpd.serve_forever()
        except KeyboardInterrupt:
            print("\nServer stopped")

if __name__ == "__main__":
    run_server()
