use axum::response::Html;

const HOME: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>redixer</title>
  <style>
    :root { color-scheme: light dark; --accent: #ff5a3c; }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      display: grid;
      place-items: center;
      padding: 2rem;
      font: 16px/1.5 system-ui, sans-serif;
      background: Canvas;
      color: CanvasText;
    }
    main { width: min(100%, 34rem); }
    h1 { margin: 0 0 .25rem; font-size: 2.5rem; letter-spacing: -.04em; }
    h1 span { color: var(--accent); }
    p { margin: 0 0 1.5rem; opacity: .8; }
    form { display: grid; gap: 1rem; }
    label { display: grid; gap: .35rem; font-weight: 600; }
    input {
      padding: .7rem .8rem;
      border: 1px solid color-mix(in srgb, CanvasText 25%, transparent);
      border-radius: .5rem;
      font: inherit;
      background: Field;
      color: FieldText;
    }
    button {
      padding: .75rem 1rem;
      border: 0;
      border-radius: .5rem;
      font: inherit;
      font-weight: 700;
      color: #fff;
      background: linear-gradient(135deg, #ff4d4d, #ff9a3c);
      cursor: pointer;
    }
    button:hover { filter: brightness(1.05); }
    output { display: block; margin-top: 1.25rem; overflow-wrap: anywhere; }
    output a { color: var(--accent); font-weight: 700; }
    footer { margin-top: 2rem; font-size: .875rem; opacity: .65; }
    code { font-size: .9em; }
  </style>
</head>
<body>
  <main>
    <h1>red<span>i</span>xer</h1>
    <p>A small, PostgreSQL-backed URL shortener.</p>

    <form id="create">
      <label>
        Destination URL
        <input name="url" type="url" placeholder="https://example.com/landing" required>
      </label>
      <label>
        Custom alias <small>(optional)</small>
        <input name="alias" pattern="[A-Za-z0-9_-]{3,32}" placeholder="my-link">
      </label>
      <button type="submit">Shorten</button>
    </form>

    <output id="result" aria-live="polite"></output>

    <footer>
      API: <code>POST /api/links</code> · <code>GET /health</code>
    </footer>
  </main>

  <script>
    const form = document.getElementById('create');
    const result = document.getElementById('result');

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      result.textContent = 'Creating…';

      const data = new FormData(form);
      const payload = { url: data.get('url') };
      const alias = data.get('alias');
      if (alias) payload.alias = alias;

      try {
        const response = await fetch('/api/links', {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(payload),
        });
        const body = await response.json();
        if (!response.ok) throw new Error(body.error || 'request failed');

        const link = document.createElement('a');
        link.href = body.short_url;
        link.textContent = body.short_url;
        result.replaceChildren(link);
      } catch (error) {
        result.textContent = error.message;
      }
    });
  </script>
</body>
</html>
"#;

pub async fn home() -> Html<&'static str> {
    Html(HOME)
}
