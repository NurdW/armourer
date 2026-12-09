// The log page: append new lines as they arrive.
//
// In a file rather than inline so the site can keep a strict Content-Security-Policy
// (`script-src 'self'`) without exceptions for one page.

(function () {
  'use strict';

  const box = document.getElementById('log');
  if (!box) { return; }

  const MAX_LINES = 2000;   // a browser tab left open for a week should not eat the machine
  const KEEP_LINES = 1500;

  function atBottom() {
    return box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  }

  function append(line) {
    const stick = atBottom();
    box.textContent += line + '\n';
    const lines = box.textContent.split('\n');
    if (lines.length > MAX_LINES) {
      box.textContent = lines.slice(-KEEP_LINES).join('\n');
    }
    if (stick) { box.scrollTop = box.scrollHeight; }
  }

  box.scrollTop = box.scrollHeight;

  // EventSource sends our session cookie by itself and reconnects on its own if the
  // connection drops, which is one less thing for a page to get wrong.
  const source = new EventSource('/logs/stream');
  source.onmessage = function (event) { append(event.data); };
  source.onerror = function () { box.classList.add('stale'); };
  source.onopen = function () { box.classList.remove('stale'); };
})();
