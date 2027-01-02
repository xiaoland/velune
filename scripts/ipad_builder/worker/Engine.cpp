#include "BuildOptions.h"
#include <cstdio>
#include <cstring>
#ifdef USE_SWIFT
#include "swift/Basic/InitializeSwiftModules.h"
#include "swift/FrontendTool/FrontendTool.h"
#endif
#ifdef USE_LLD
#include "lld/Common/Driver.h"
LLD_HAS_DRIVER(macho)
#endif
extern "C" int runEngine(int count, const char **av) {
  if (count < 1)
    return 64;
#ifdef USE_SWIFT
  if (!strcmp(av[0], "swift-frontend")) {
    initializeSwiftModules();
    return swift::performFrontend({av + 1, size_t(count - 1)}, av[0],
                                  (void *)&runEngine);
  }
#endif
#ifdef USE_LLD
  if (!strcmp(av[0], "ld64.lld"))
    return lld::lldMain({av, size_t(count)}, llvm::outs(), llvm::errs(),
                        {{lld::Darwin, &lld::macho::link}})
        .retCode;
#endif
  if (!strcmp(av[0], "prepare"))
    return 0;
  fprintf(stderr, "unavailable tool %s\n", av[0]);
  return 69;
}
