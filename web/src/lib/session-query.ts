// SPDX-License-Identifier: Apache-2.0

/** The query that answers "is this browser signed in?". Any 401 invalidates it. */
export const SESSION_QUERY = ['auth-session'] as const
