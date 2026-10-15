#!/usr/bin/env python3
"""Independent Gregorian fixtures; stdout is intentionally reproducible."""
from datetime import datetime, timedelta
from random import Random

epoch = datetime(1970, 1, 1)
maximum = datetime(9999, 12, 31, 23, 59, 59, 999000)
rng = Random(4648)
values = [epoch, datetime(2026, 10, 1, 21, 30, 45), datetime(2028, 2, 29),
          datetime(2100, 2, 28, 23, 59, 59), datetime(2100, 3, 1),
          datetime(2400, 2, 29), maximum]
limit = (maximum - epoch) // timedelta(milliseconds=1)
values += [epoch + timedelta(milliseconds=rng.randrange(limit + 1)) for _ in range(3000)]
print("# Python 3.14 datetime; seed 4648; unix_ms offset_seconds year month day hour minute second")
for local in values:
    offsets = [0, 25200, -18000, 86399, -86399] if local in values[:7] else [rng.randrange(-86399, 86400)]
    for offset in offsets:
        # Compute the integer timedelta without float timestamp rounding at year 9999.
        millis = (local - epoch) // timedelta(milliseconds=1) - offset * 1000
        print(millis, offset, local.year, local.month, local.day, local.hour, local.minute, local.second)
