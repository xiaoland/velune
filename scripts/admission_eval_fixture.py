"""Synthetic resource samples for isolated CLI fixtures, never installed."""


def inject_samples(scripts):
    path = scripts / "host_admission.py"
    source = path.read_text()
    path.write_text(source.replace('if __name__ == "__main__":', '''
def memory():
    sample = (json.loads(Path(os.environ["TEST_SAMPLE"]).read_text()) if os.environ.get("TEST_SAMPLE")
              else dict(available_gib=32, pressure=1, swapout_mib_s=0))
    elapsed = time.monotonic()
    idle = sample.pop("idle_cores", 9)
    sample.update(available=int(sample.pop("available_gib") * GIB),
                  swap_used=8 * GIB, swap_total=10 * GIB, memory_level=35,
                  swapins=int(sample.pop("swapin", 0) * elapsed * (1 << 20)), swapouts=int(sample.pop("swapout_mib_s") * elapsed * (1 << 20)),
                  compression=int(sample.pop("compression_mib_s", 0) * elapsed * (1 << 20)),
                  cpu_count=10, cpu_ticks=[int(elapsed * (10-idle)*100), 0, int(elapsed*idle*100), 0])
    return sample
process_tree_memory = lambda: {}
RECHECK_SECONDS = .1
if os.environ.get("TEST_BACKFILL_SECONDS"):
    policy.BACKFILL_SECONDS = float(os.environ["TEST_BACKFILL_SECONDS"])
if __name__ == "__main__":'''))
