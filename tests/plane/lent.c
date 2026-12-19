// When memory lent to the card may be written again (clients/windows/plane.c), with a card that
// is slow, that fails, or that can't make a fence. Needs none.
#include "../../clients/windows/plane.c"
#include <stdio.h>

static GLenum answer;
static int finished, forgotten;
static GLenum waits(GLsync s, GLbitfield b, GLuint64 most) { return (void)s, (void)b, (void)most, answer; }
static GLsync makes(GLenum a, GLbitfield b) { return (void)a, (void)b, (GLsync)1; }
static GLsync fails(GLenum a, GLbitfield b) { return (void)a, (void)b, (GLsync)0; }
static void finishes(void) { ++finished; }
static void flushes(void) {}
static void forgets(GLsync s) { (void)s, ++forgotten; }

static int bad;
static void is(const char *what, bool ok) { printf("%s: %s\n", ok ? "ok" : "WRONG", what), bad += !ok; }

int main(void) {
    Lent l = {.fence = makes, .wait = waits, .finish = finishes, .flush = flushes, .forget = forgets};
    is("nothing was lent", lent_back(&l, 0));
    lent_out(&l);
    answer = GL_TIMEOUT_EXPIRED;
    is("the card still reads", !lent_back(&l, 0) && !lent_back(&l, 0) && l.reads && !finished);
    answer = GL_CONDITION_SATISFIED;
    is("it's done", lent_back(&l, 0) && !l.reads && forgotten == 1 && !finished);
    lent_out(&l);
    answer = GL_ALREADY_SIGNALED;
    is("it was done before", lent_back(&l, 0) && !l.reads && !finished);
    lent_out(&l);
    answer = GL_WAIT_FAILED;
    is("a wait that fails waits for everything", lent_back(&l, 0) && !l.reads && finished == 1);
    l.fence = fails;
    lent_out(&l);
    is("so does a fence that can't be made", finished == 2 && lent_back(&l, 0));
    return bad != 0;
}
