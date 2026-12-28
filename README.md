# Laminar's website

This branch is [laminardesktop.org](https://laminardesktop.org). It has no code of Laminar in it: that is on [main](https://github.com/anantn/laminar). GitHub Pages serves the folder `www/`, and a push to this branch puts it up. It goes up together with the newest release’s Flatpak source, which has the address `/flatpak/` ([how](https://github.com/anantn/laminar/blob/main/.github/workflows/flatpak.yml)).

```sh
./build.py                                # writes www/. Needs uv (https://docs.astral.sh/uv)
python3 -m http.server -d www
```

Change the text, build, look at it, and commit both.

- `content/` has the pages, each once, in Markdown. `robots.txt` and `sitemap.xml` come from the same list. The old address `/install/` leads to the downloads on the home page. `index.md` and `home/faq.json` are not shown anywhere at the moment. Change `updated` when you change what a page says.
- `home/` has the home page, `home.py` puts it together. `devices.py` places the recordings in the device cut-outs and `icons.py` the marks of the platforms.
- `media/` has the home page's pictures, recordings and fonts. A recording that isn't there is left out of the page, or its words stand alone. `PICTURES=FOLDER ./build.py SOMEWHERE` shows the page with others.
- The branch keeps every version of a recording for good. So add one only when it is final, and small: a few MB.
- `WHEN` in `build.py` says if there are downloads. `later`, the usual one, shows the buttons, `now` tells people to build Laminar. Text that differs stands as `{{now: …}}{{later: …}}`. `FILES` has the names of the files: the links always lead to the newest release, so `VERSION` has to change with each one, and the page must not go up before those files are there.
- The old addresses /testflight/ and /#testflight lead to the iPhone, iPad, and Apple TV entry.
- `static/preview.jpg` is the picture for links, 1800x945. It names the platforms, so it changes when they do, under a new file name, because X keeps old previews. `card.jpg` is the one before it; old previews may still load it.

What a page says:

- It starts with the answer, says what Laminar can't do, and has a date.
- Say only what the README of the published version says. The site is about Laminar: it names no other remote desktop and compares with none.
- A recording says how it was made.

Nothing on the site is fetched from anywhere else, and every page reads the same without scripts.

Laminar's [license](LICENSE) covers the text and code. The recordings show programs, a game, a video, and an article by others: the end of the home page names them and their terms. The fonts are under the [Open Font License](FONTS.txt).
