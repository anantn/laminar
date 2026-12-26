#include "../../core/live/include/Live.h"
unsigned configureDisplay(unsigned width, unsigned height, unsigned scale, unsigned hz, unsigned product);
void releaseDisplay(void);
// The picture of the live_frame that comes next, as the encoder wants it, once
// this MTLCommandBuffer is done. Null when there is none, so that an older one
// is never coded in its place. Call it before every live_frame, on its thread.
void layer_ahead(const void *picture, const void *command);
