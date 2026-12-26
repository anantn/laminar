"""Device cut-outs and glass measurements, as percentages of each cut-out."""
# The devices of the first picture: product pictures, cut out, with the real screens in them. (width, height) of the picture, and where the glass lies in it.
REAL = {"tv": ((1240, 777), (0.536, 1.070, 98.861, 88.770)), "win": ((1000, 702), (8.235, 3.56, 83.529, 80.838)), "display": ((1182, 888), (2.2, 3.041, 95.601, 71.622)), "deck": ((1000, 403), (24.053, 10.641, 52.059, 80.082)),
        "duo": ((900, 728), (8.723, 3.946, 82.555, 70.356)),
        "phone": ((460, 995), (3.861, 1.905, 91.763, 96.012)), "studio": ((420, 203), None)}


def real(kind, words, film=""):
    """One of them. With a film it runs on the glass, over the still picture that is already there."""
    (w, h), at = REAL[kind]; style = "left:%s%%;top:%s%%;width:%s%%;height:%s%%" % at if at else ""
    return f'<div class="real {kind}"><img src="media/{kind}.webp" width="{w}" height="{h}" alt="{words}">' + (f'<video muted playsinline loop preload="none" data-src="media/{film}.mp4" style="{style}" aria-hidden="true"></video>' if film else "") + "</div>"


# From cutnew.py. The lens and the curved edges are part of the overlay.
FRAMES = {
    "monitor": ((1182, 887), (2.1997, 3.044, 95.6007, 71.7024)),
    "folded": ((840, 1170), (5.2133, 2.8912, 90.7583, 94.7279)),
}


def screen(kind, name, w, h, alt):
    (width, height), glass = FRAMES[kind]
    style = "left:%s%%;top:%s%%;width:%s%%;height:%s%%" % glass
    return (f'<div class="device {kind}"><div class="glass" style="{style}">'
            f'<img loading="lazy" width="{w}" height="{h}" alt="{alt}" src="media/{name}.jpg">'
            f'<video muted playsinline preload="none" width="{w}" height="{h}" data-src="media/{name}.mp4" aria-hidden="true"></video>'
            f'</div><img loading="lazy" src="media/{kind}.webp" width="{width}" height="{height}" alt=""></div>')
