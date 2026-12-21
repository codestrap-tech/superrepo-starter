// In the full-disk test's loader, send new Parquet files to Linux's /dev/full
// until the test removes its marker. The kernel returns ENOSPC on the write.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int open(const char *path, int flags, ...) {
    int (*open_file)(const char *, int, ...) = dlsym(RTLD_NEXT, "open");
    mode_t mode = 0;
    if ((flags & O_CREAT) || (flags & O_TMPFILE) == O_TMPFILE) {
        va_list args;
        va_start(args, flags);
        mode = va_arg(args, mode_t);
        va_end(args);
    }

    const char *extension = strrchr(path, '.');
    if ((flags & O_CREAT) && extension && strcmp(extension, ".parquet") == 0) {
        const char *marker = getenv("MALLARD_TEST_FULL_DISK");
        if (marker && access(marker, F_OK) == 0) {
            return open_file("/dev/full", O_WRONLY | O_CLOEXEC);
        }
    }
    return open_file(path, flags, mode);
}
