/* SPDX-License-Identifier: GPL-2.0-only OR MIT */

/*
 * Events sent from the kernel probes to user space through the ring buffer.
 *
 * This header is the single definition of the event layout. The Rust types
 * are generated from it at build time, so a change here changes both sides.
 */

#ifndef OBSIDIAN_EVENTS_H
#define OBSIDIAN_EVENTS_H

#define TASK_COMM_LEN 16
#define MAX_FILENAME_LEN 256
#define MAX_ARGS_LEN 1024

enum event_kind {
	EVENT_EXEC = 1,
	EVENT_EXIT = 2,
	EVENT_FORK = 3,
};

/* The first field of every event. */
struct event_header {
	__u32 kind;     /* enum event_kind */
	__u32 pid;      /* process ID (the kernel's tgid) */
	__u64 time_ns;  /* nanoseconds since boot, including suspend */
	__u64 cgroup_id;
};

/* A process replaced its program with execve(). */
struct exec_event {
	struct event_header header;
	__u32 ppid;
	__u32 uid;
	__u32 gid;
	__u32 args_len;       /* bytes used in args */
	__u8 args_truncated;  /* 1 if the arguments didn't fit */
	__u8 _pad[3];
	char comm[TASK_COMM_LEN];
	char filename[MAX_FILENAME_LEN];  /* path passed to execve(), NUL-terminated */
	char args[MAX_ARGS_LEN];          /* NUL-separated arguments, argv[0] first */
};

/* The last thread of a process exited. */
struct exit_event {
	struct event_header header;
	__u32 ppid;
	__s32 exit_code;      /* raw wait status: (code << 8) | signal */
	__u64 start_time_ns;  /* when the process started, nanoseconds since boot */
	char comm[TASK_COMM_LEN];
};

/* A new process was created with fork() or clone(). Threads are not reported. */
struct fork_event {
	struct event_header header;  /* pid is the new child */
	__u32 ppid;
	__u8 kernel_thread;  /* 1 if the child is a kernel thread */
	__u8 _pad[3];
	char comm[TASK_COMM_LEN];
};

#endif /* OBSIDIAN_EVENTS_H */
