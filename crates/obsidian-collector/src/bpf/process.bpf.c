// SPDX-License-Identifier: GPL-2.0-only OR MIT

/*
 * Process lifecycle probes: a process is created (fork), runs a new program
 * (exec) and exits.
 *
 * Each probe attaches to a scheduler tracepoint. "tp_btf" programs get the
 * tracepoint's arguments as typed kernel pointers, and every struct field is
 * read with BPF_CORE_READ, so libbpf can fix up the field offsets for the
 * kernel the program is loaded on (CO-RE).
 */

#include "vmlinux.h"
#include <bpf/bpf_core_read.h>
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>

#include "events.h"

/* Task flag for kernel threads, from include/linux/sched.h. */
#define PF_KTHREAD 0x00200000

char LICENSE[] SEC("license") = "Dual MIT/GPL";

/* Shared with user space: all events go through this one ring buffer. */
struct {
	__uint(type, BPF_MAP_TYPE_RINGBUF);
	__uint(max_entries, 1 << 20); /* 1 MiB */
} events SEC(".maps");

/* Events lost because the ring buffer was full, counted per CPU. */
struct {
	__uint(type, BPF_MAP_TYPE_PERCPU_ARRAY);
	__uint(max_entries, 1);
	__type(key, __u32);
	__type(value, __u64);
} dropped SEC(".maps");

/*
 * Unused globals, so the event types end up in the program's type
 * information and the Rust bindings get generated for them.
 */
struct exec_event _exec_event = {};
struct exit_event _exit_event = {};
struct fork_event _fork_event = {};
enum event_kind _event_kind = 0;

static __always_inline void count_drop(void)
{
	__u32 key = 0;
	__u64 *count = bpf_map_lookup_elem(&dropped, &key);

	if (count)
		*count += 1;
}

static __always_inline void fill_header(struct event_header *header, __u32 kind, __u32 pid)
{
	header->kind = kind;
	header->pid = pid;
	header->time_ns = bpf_ktime_get_boot_ns();
	header->cgroup_id = bpf_get_current_cgroup_id();
}

SEC("tp_btf/sched_process_exec")
int BPF_PROG(handle_exec, struct task_struct *task, pid_t old_pid, struct linux_binprm *bprm)
{
	struct exec_event *event;
	struct mm_struct *mm;
	unsigned long args_start, args_len;
	__u64 uid_gid;

	event = bpf_ringbuf_reserve(&events, sizeof(*event), 0);
	if (!event) {
		count_drop();
		return 0;
	}

	fill_header(&event->header, EVENT_EXEC, BPF_CORE_READ(task, tgid));
	event->ppid = BPF_CORE_READ(task, real_parent, tgid);

	/* The tracepoint runs in the context of the process itself. */
	uid_gid = bpf_get_current_uid_gid();
	event->uid = (__u32)uid_gid;
	event->gid = uid_gid >> 32;
	bpf_get_current_comm(event->comm, sizeof(event->comm));
	bpf_probe_read_kernel_str(event->filename, sizeof(event->filename),
				  BPF_CORE_READ(bprm, filename));

	/* The arguments are in the new program's memory, NUL-separated. */
	mm = BPF_CORE_READ(task, mm);
	args_start = BPF_CORE_READ(mm, arg_start);
	args_len = BPF_CORE_READ(mm, arg_end) - args_start;
	event->args_truncated = 0;
	if (args_len > MAX_ARGS_LEN) {
		args_len = MAX_ARGS_LEN;
		event->args_truncated = 1;
	}
	if (bpf_probe_read_user(event->args, args_len, (void *)args_start) != 0)
		args_len = 0;
	event->args_len = args_len;
	__builtin_memset(event->_pad, 0, sizeof(event->_pad));

	bpf_ringbuf_submit(event, 0);
	return 0;
}

SEC("tp_btf/sched_process_exit")
int BPF_PROG(handle_exit, struct task_struct *task)
{
	struct exit_event *event;
	struct task_struct *leader;

	/* Runs for every thread. Only report the last one, when the process is gone. */
	if (BPF_CORE_READ(task, signal, live.counter) != 0)
		return 0;

	event = bpf_ringbuf_reserve(&events, sizeof(*event), 0);
	if (!event) {
		count_drop();
		return 0;
	}

	leader = BPF_CORE_READ(task, group_leader);
	fill_header(&event->header, EVENT_EXIT, BPF_CORE_READ(task, tgid));
	event->ppid = BPF_CORE_READ(task, real_parent, tgid);
	event->exit_code = BPF_CORE_READ(task, exit_code);
	event->start_time_ns = BPF_CORE_READ(leader, start_boottime);
	BPF_CORE_READ_STR_INTO(&event->comm, leader, comm);

	bpf_ringbuf_submit(event, 0);
	return 0;
}

SEC("tp_btf/sched_process_fork")
int BPF_PROG(handle_fork, struct task_struct *parent, struct task_struct *child)
{
	struct fork_event *event;
	__u32 pid = BPF_CORE_READ(child, pid);
	__u32 tgid = BPF_CORE_READ(child, tgid);

	/* A new thread inside an existing process, not a new process. */
	if (pid != tgid)
		return 0;

	event = bpf_ringbuf_reserve(&events, sizeof(*event), 0);
	if (!event) {
		count_drop();
		return 0;
	}

	fill_header(&event->header, EVENT_FORK, tgid);
	event->ppid = BPF_CORE_READ(child, real_parent, tgid);
	event->kernel_thread = (BPF_CORE_READ(child, flags) & PF_KTHREAD) != 0;
	__builtin_memset(event->_pad, 0, sizeof(event->_pad));
	BPF_CORE_READ_STR_INTO(&event->comm, child, comm);

	bpf_ringbuf_submit(event, 0);
	return 0;
}
