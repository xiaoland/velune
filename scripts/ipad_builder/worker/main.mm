#import <UIKit/UIKit.h>
#include <vector>
#include <zlib.h>
extern "C" int runEngine(int, const char **);
static bool readFull(gzFile f, void *data, size_t len) {
  return gzread(f, data, (unsigned)len) == len;
}
static bool unpack(gzFile f) {
  NSFileManager *fm = NSFileManager.defaultManager;
  char buf[65536];
  for (;;)
    @autoreleasepool {
      uint32_t n, size;
      if (!readFull(f, &n, 4))
        return false;
      if (!n)
        return true;
      if (n >= sizeof buf || !readFull(f, buf, n) || !readFull(f, &size, 4))
        return false;
      if (memchr(buf, 0, n))
        return false;
      buf[n] = 0;
      NSString *path = @(buf);
      if (!path || path.isAbsolutePath ||
          [path.pathComponents containsObject:@".."])
        return false;
      if (![fm createDirectoryAtPath:path.stringByDeletingLastPathComponent
              withIntermediateDirectories:YES
                               attributes:nil
                                    error:nil])
        return false;
      FILE *out = fopen(buf, "wb");
      if (!out)
        return false;
      while (size) {
        unsigned block = MIN(size, sizeof buf);
        if (!readFull(f, buf, block) || fwrite(buf, 1, block, out) != block) {
          fclose(out);
          return false;
        }
        size -= block;
      }
      if (fclose(out))
        return false;
    }
}
@interface Lab : UIResponder <UIApplicationDelegate>
@property(nonatomic, strong) UIWindow *window;
@property(nonatomic, strong) UILabel *report;
@end
@implementation Lab
- (BOOL)application:(UIApplication *)app
    didFinishLaunchingWithOptions:(NSDictionary *)opts {
  self.window = [[UIWindow alloc] initWithFrame:UIScreen.mainScreen.bounds];
  UIViewController *vc = [UIViewController new];
  self.window.rootViewController = vc;
  vc.view.backgroundColor = UIColor.systemBackgroundColor;
  self.report =
      [[UILabel alloc] initWithFrame:CGRectInset(vc.view.bounds, 40, 40)];
  self.report.autoresizingMask =
      UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
  self.report.numberOfLines = 0;
  self.report.text = @"正在准备编译环境";
  [vc.view addSubview:self.report];
  [self.window makeKeyAndVisible];
  app.idleTimerDisabled = YES;
  NSThread *t = [[NSThread alloc] initWithTarget:self
                                        selector:@selector(work)
                                          object:nil];
  t.stackSize = 16 * 1024 * 1024;
  [t start];
  return YES;
}
- (void)work {
  @autoreleasepool {
    NSString *root = NSSearchPathForDirectoriesInDomains(NSDocumentDirectory,
                                                         NSUserDomainMask, YES)
                         .firstObject;
    if (chdir(root.fileSystemRepresentation))
      return;
    NSData *input = [NSData dataWithContentsOfFile:@"job.json"];
    NSArray *job = input ? [NSJSONSerialization JSONObjectWithData:input
                                                           options:0
                                                             error:nil]
                         : nil;
    int status = 64;
    NSDate *start = NSDate.date;
    if ([job isKindOfClass:NSArray.class] && job.count) {
      freopen("diagnostics.txt", "w", stderr);
      setbuf(stderr, NULL);
      fprintf(stderr, "%s\n", job.description.UTF8String);
      gzFile f = gzopen("payload.gz", "rb");
      bool ok = true;
      if (f) {
        ok = unpack(f);
        gzclose(f);
        if (ok)
          unlink("payload.gz");
      }
      NSMutableArray *args = [NSMutableArray array];
      for (id item in job) {
        if (![item isKindOfClass:NSString.class]) {
          ok = false;
          break;
        }
        [args addObject:[item stringByReplacingOccurrencesOfString:@"$ROOT"
                                                        withString:root]];
      }
      std::vector<const char *> av;
      for (NSString *item in args)
        av.push_back(item.UTF8String);
      av.push_back(nullptr);
      status = ok ? runEngine((int)args.count, av.data()) : 74;
      fflush(nullptr);
    }
    NSString *result = [NSString
        stringWithFormat:@"Build · %@ · %d · %.2fs",
                         [job isKindOfClass:NSArray.class] && job.count
                             ? job.firstObject
                             : @"等待任务",
                         status, -start.timeIntervalSinceNow];
    [result writeToFile:@"status.txt"
             atomically:YES
               encoding:NSUTF8StringEncoding
                  error:nil];
    printf("LAB_DONE %s\n", result.UTF8String);
    fflush(stdout);
    dispatch_async(dispatch_get_main_queue(), ^{
      self.report.text = result;
      UIApplication.sharedApplication.idleTimerDisabled = NO;
    });
  }
}
@end
int main(int argc, char **argv) {
  @autoreleasepool {
    return UIApplicationMain(argc, argv, nil, NSStringFromClass(Lab.class));
  }
}
