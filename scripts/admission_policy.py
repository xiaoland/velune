"""Resource and ordering rules shared by live admission and historical replay."""

GIB = 1 << 30
MIB = 1 << 20
# Dec 30 – Jan 1 pressure samples: P90 of 610 heavy lease spans was 393s.
BACKFILL_SECONDS = 400
# A large job rarely fits this host's free memory, so one may always exceed the
# budget. Jobs this small in total must not take that place.
LIGHT_GIB = 1
SWAPOUT_LIMIT = 32
SWAP_LIMIT = 64
# Swapping while the user types is what this host must avoid; an agent build can wait until they leave.
USER_AWAY_SECONDS = 300
USER_ACTIVE = "用户正在使用电脑"


def rates(memory, previous, elapsed):
    if previous is None or elapsed <= 0:
        return {}
    result = {}
    for key in ("swapins", "swapouts", "compression"):
        if key in memory and key in previous and memory[key] >= previous[key]:
            result[key + "_mib_s"] = (memory[key] - previous[key]) / MIB / elapsed
    if "cpu_ticks" in memory and "cpu_ticks" in previous:
        delta = [now - past for now, past in zip(memory["cpu_ticks"], previous["cpu_ticks"])]
        if min(delta) >= 0 and sum(delta) > 0:
            result["idle_cores"] = memory.get("cpu_count", 1) * delta[2] / sum(delta)
    return result


def headroom(current, memory, trees, reserve):
    # Available already reflects the host's occupied pages (including build
    # footprints). Only the growth still expected from each lease is reserved.
    pending = sum(max(0, int(lease["cost"] * GIB) - trees.get(lease["pid"], 0)) for lease in current)
    return memory["available"] - pending - int(reserve)


def resource_reason(job, current, memory, measured, room, *, darwin, pressure_check=True):
    if memory is None:
        return "资源读数不可用" if current else None
    if not darwin:
        if current and (memory["pressure"] != 1 or room < job["cost"] * GIB):
            return "内存余量不足或内存压力异常"
        return None
    critical = memory["pressure"] >= 4 or memory.get("memory_level", 100) <= 10
    near_swap_limit = (memory.get("swap_total", 0) > 0 and
                       memory["swap_used"] >= .9 * memory["swap_total"] and memory["pressure"] >= 2)
    # Single builds keep the previous severe-pressure protection. Parallel
    # builds need a real interval regardless of historical swap occupancy.
    if current or (job["gated"] and pressure_check):
        if critical:
            return f"严重内存压力 {memory['pressure']}"
        if current or near_swap_limit:
            # Compression is recorded but never decides: this Mac averages 650 MiB/s
            # over weeks, so any useful limit would forbid parallel builds outright.
            if not {"swapins_mib_s", "swapouts_mib_s"} <= measured.keys():
                return "正在采样换页速率"
            swapin = measured["swapins_mib_s"]
            swapout = measured["swapouts_mib_s"]
            if swapin + swapout >= SWAP_LIMIT or (current and swapout >= SWAPOUT_LIMIT):
                return f"换页 {swapin + swapout:.0f} MiB/s"
        if (not current and not job.get("priority") and not job.get("legacy_owner")
                and memory.get("user_idle_s", USER_AWAY_SECONDS) < USER_AWAY_SECONDS
                and memory["available"] < job["cost"] * GIB):
            return (f"{USER_ACTIVE}，可用内存 {memory['available'] / GIB:.2f} GiB 放不下 {job['cost']:.2f} GiB，"
                    f"等内存足够或用户离开 {USER_AWAY_SECONDS // 60} 分钟")
    if current:
        only_large = room >= 0 and sum(lease["cost"] for lease in current) <= LIGHT_GIB
        if room < job["cost"] * GIB and not only_large:
            return f"内存余量 {room / GIB:.2f} GiB 不足"
        if measured.get("idle_cores", 0) < 1:
            return "CPU 空闲不足 1 核或正在采样"
    return None


def choose(waiting, current, memory, measured, room, now, *, darwin, lock_available, pressure_check=True, legacy_priority=False):
    """Return eligible ticket id and per-ticket wait reasons, in arrival order.

    An inherited exclusive lock is already executing an old build. Let its
    inner admission finish before admitting ordinary waiters that depend on it.
    """
    reasons = {}
    legacy = [job for job in waiting if job.get("legacy_owner")]
    priority = [job for job in waiting if job.get("priority")]
    favored = legacy or priority
    if legacy_priority and not legacy:
        return None, {job["id"]: "旧入口用户优先任务已登记" for job in waiting}
    if favored:
        candidates = favored[:1]
        reasons.update((job["id"], "旧入口已持锁" if legacy else "用户优先任务已登记")
                       for job in waiting if job not in candidates)
    elif any(lease.get("priority") for lease in current):
        return None, {job["id"]: "用户优先任务运行中" for job in waiting}
    else:
        candidates = waiting
    for job in candidates:
        if job.get("priority") and current and not job.get("legacy_owner"):
            reason = "用户优先任务等待运行中任务结束"
        elif job.get("shared") and not lock_available:
            reason = "旧入口独占构建锁"
        else:
            reason = resource_reason(job, current, memory, measured, room, darwin=darwin,
                                     pressure_check=pressure_check)
        if reason is None:
            return job["id"], reasons
        reasons[job["id"]] = reason
        if reason.startswith(USER_ACTIVE):
            continue  # This can last all day; small jobs that fit must not queue behind it.
        if not darwin or now - job["arrived"] >= BACKFILL_SECONDS:
            reasons.update((later["id"], "队首等待已达上限，等待排空" if darwin else "等待先到的任务")
                           for later in candidates if later["id"] not in reasons)
            break
    return None, reasons
