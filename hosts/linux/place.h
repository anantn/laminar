#pragma once
// Where the shared monitor begins on the X screen, and how many of the screen's rows
// lie below it. All 0: the whole screen. Set between sessions, while nothing captures.
struct Place {
  int x = 0, y = 0, below = 0;
  bool part = false; // there is more of the screen than this
};
inline Place place;
