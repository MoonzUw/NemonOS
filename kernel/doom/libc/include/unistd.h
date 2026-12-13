#ifndef _NM_UNISTD_H
#define _NM_UNISTD_H
#include <stddef.h>
int usleep(unsigned us);
int access(const char *p, int m);
int isatty(int fd);
#define F_OK 0
#define R_OK 4
#define W_OK 2
#endif
