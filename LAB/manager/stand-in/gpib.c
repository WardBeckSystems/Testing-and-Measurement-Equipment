/* A stand-in for the linux-gpib library, for the tests only: the functions src/gpib.rs calls, with the types of the
 * library's header `gpib/ib.h`, and one instrument at primary address 22. No board or device file is opened.
 *
 * Each call is written as one line to the file the environment names in STAND_IN_GPIB_RECORD. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* the status bits of a call, and the error numbers, as the library numbers them */
#define STATUS_END (1 << 13)
#define STATUS_TIMED_OUT (1 << 14)
#define STATUS_ERROR (1 << 15)
#define NO_LISTENER 2
#define ABORTED 6

static _Thread_local int status;
static _Thread_local int error_number;
static _Thread_local long count;
/* how many descriptors are open: more than one means that two questions overlap */
static int open_descriptors;
static int primary_address;
static char question[256];
static char *answer;
static size_t answer_length;
static size_t answer_given;

static void record(const char *text) {
    FILE *file = fopen(getenv("STAND_IN_GPIB_RECORD"), "a");
    if (file == NULL) abort();
    fprintf(file, "%s\n", text);
    fclose(file);
}

static void prepare(const char *text, size_t length) {
    free(answer);
    answer = malloc(length + 1);
    if (answer == NULL) abort();
    if (text != NULL) memcpy(answer, text, length); else memset(answer, '7', length);
    answer_length = length;
    answer_given = 0;
}

int ibdev(int board, int primary, int secondary, int limit, int send_end, int end_of_string) {
    char line[128];
    snprintf(line, sizeof line, "ibdev %d %d %d %d %d %d", board, primary, secondary, limit, send_end, end_of_string);
    record(line);
    if (__atomic_add_fetch(&open_descriptors, 1, __ATOMIC_SEQ_CST) > 1) record("OVERLAP");
    primary_address = primary;
    /* long enough for a second question to arrive while this one is open */
    usleep(20000);
    return 7;
}

int ibwrt(int descriptor, const void *message, long length) {
    char line[300];
    snprintf(line, sizeof line, "ibwrt %d %.*s", descriptor, (int)length - 1, (const char *)message);
    record(line);
    if (((const char *)message)[length - 1] != '\n') record("NO LINE FEED");
    count = length;
    if (primary_address != 22) {
        error_number = NO_LISTENER;
        return status = STATUS_ERROR;
    }
    snprintf(question, sizeof question, "%.*s", (int)length - 1, (const char *)message);
    if (strncmp(question, "SIZE? ", 6) == 0) prepare(NULL, (size_t)atol(question + 6));
    else if (strcmp(question, "EMPTY?") == 0) prepare("\n", 1);
    else if (strcmp(question, "NOTHING?") == 0) prepare("", 0);
    else if (strcmp(question, "NOEND?") == 0) prepare("3235A\n", 6);
    else if (strcmp(question, "HALF?") == 0) prepare("32", 2);
    else if (strcmp(question, "*IDN?") == 0) prepare("HEWLETT-PACKARD,STANDIN,0,1\n", 28);
    else prepare("16\n", 3);
    return status = 0;
}

int ibrd(int descriptor, void *piece, long length) {
    (void)descriptor;
    size_t left = answer_length - answer_given;
    int no_end = strcmp(question, "NOEND?") == 0 || strcmp(question, "HALF?") == 0;
    if (strcmp(question, "SILENT?") == 0 || (no_end && left == 0)) {
        count = 0;
        error_number = ABORTED;
        return status = STATUS_ERROR | STATUS_TIMED_OUT;
    }
    size_t given = left < (size_t)length ? left : (size_t)length;
    /* the identity comes in two pieces */
    if (strcmp(question, "*IDN?") == 0 && answer_given == 0) given = 10;
    memcpy(piece, answer + answer_given, given);
    answer_given += given;
    count = (long)given;
    if (no_end) {
        /* what came before the time limit is given with the error, as the library does */
        error_number = ABORTED;
        return status = STATUS_ERROR | STATUS_TIMED_OUT;
    }
    return status = answer_given == answer_length ? STATUS_END : 0;
}

int ibloc(int descriptor) {
    (void)descriptor;
    record("ibloc");
    return status = 0;
}

int ibonl(int descriptor, int on_line) {
    char line[64];
    snprintf(line, sizeof line, "ibonl %d %d", descriptor, on_line);
    __atomic_sub_fetch(&open_descriptors, 1, __ATOMIC_SEQ_CST);
    record(line);
    return status = 0;
}

int ThreadIbsta(void) { return status; }
int ThreadIberr(void) { return error_number; }
long ThreadIbcntl(void) { return count; }

const char *gpib_error_string(int number) {
    if (number == NO_LISTENER) return "stand-in: no listener";
    return number == ABORTED ? "stand-in: time limit" : NULL;
}

/* only this library has it, so a test can tell that it speaks to no real bus */
int stand_in_for_tests(void) { return 1; }
