#!/system/bin/sh
set -eu
umask 077
here="$PWD"
test -f bench.jar && test -f base.apk && test -f store.apkr && test -f base.apk.zst || exit 1
size=$1;cache=$2
shift 2
test "$(stat -c %s base.apk)" -eq "$size"
state(){
    battery=$(dumpsys battery)
    temp=$(echo "$battery" | awk '/temperature:/ {print $2;exit}')
    level=$(echo "$battery" | awk '/level:/ {print $2;exit}')
    heat=$(dumpsys thermalservice | awk '/Thermal Status:/ {print $3;exit}')
    online=$(cat /sys/devices/system/cpu/online)
    allowed=$(awk '/Cpus_allowed_list:/ {print $2;exit}' /proc/self/status)
    printf 'STATE %s %s %s %s %s %s\n' "$1" "$temp" "$level" "$heat" "$online" "$allowed"
    test "$online" = "0-7" && test "$allowed" = "0-7" && test "$heat" = 0 && test "$temp" -lt 420 && test "$level" -gt 12 || { echo UNHEALTHY;exit 22; }
}
test "$#" = 3 || exit 66
state start
for method in "$@";do
  case "$method" in
   file|stream) file=store.apkr;out=storepack.apk;;
   zstd) file=base.apk.zst;out=zstd.apk;;
   *)exit 77;;
  esac
  tries=0
  while :;do
    rc=0
    CLASSPATH="$here/bench.jar" LD_LIBRARY_PATH="$here" /system/bin/app_process64 -Djava.library.path="$here" /system/bin io.github.zzjzzj1.storepack.demo.BenchDriver "$here" "$method" "$cache" "$size" || rc=$?
    if test "$rc" = 0;then break;fi
    if test "$rc" != 32 || test "$tries" -ge 3; then echo FAILED_DRIVER "$method" "$rc";exit 33;fi
    tries=$((tries+1))
    if test "$tries" = 2; then
     cp "$file" refresh.tmp
     ./sync-inputs refresh.tmp
     cmp -s "$file" refresh.tmp
     mv refresh.tmp "$file"
    fi
    ./sync-inputs "$file"
  done
  ./compare base.apk "$out" "$size" || { echo MISMATCH;exit 88; }
  rm "$out"
done
state end
echo COMPLETE
