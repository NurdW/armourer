// Ask before doing something a person might have clicked by accident.
//
// Written as a file with `data-confirm` attributes rather than `onsubmit="..."` in the HTML
// so the site can keep `script-src 'self'` and still have the check.

(function () {
  'use strict';

  document.addEventListener('submit', function (event) {
    const form = event.target.closest('form[data-confirm]');
    if (!form) { return; }
    // If it has already been confirmed once, let it through.
    if (form.dataset.confirmed === 'yes') { return; }
    event.preventDefault();
    if (window.confirm(form.dataset.confirm)) {
      form.dataset.confirmed = 'yes';
      form.requestSubmit();
    }
  });
})();
