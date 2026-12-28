# bacnet-kit website

The landing page and field guide build as a static site with Zola 0.23.6. From this directory, run:

```sh
zola serve
```

Open the address Zola prints. Edit guides in `content/docs/`, layouts in `templates/`, and styles in `static/`.

The results table in `content/docs/status.md` is written by `just peers-page`. Do not edit it by hand.

## Check and publish

```sh
zola check
zola build
```

Zola writes HTML, assets, a sitemap and robots.txt to `public/`. List a new guide in `static/llms.txt` too. Use Zola content links in Markdown and `get_url` in templates so links work in both preview and production.

The [workflow](../.github/workflows/site.yml) builds pull requests and deploys changes from `main` to GitHub Pages.
