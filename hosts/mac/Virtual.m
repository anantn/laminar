// Runtime-only bridge. No private class references at link time.
#import <AppKit/AppKit.h>
@protocol VirtualMode
- (instancetype)initWithWidth:(NSUInteger)width height:(NSUInteger)height refreshRate:(double)rate;
@end
@protocol VirtualScreen
- (instancetype)initWithDescriptor:(id)descriptor;
- (BOOL)applySettings:(id)settings;
- (CGDirectDisplayID)displayID;
@end

// Change the mode in place so windows stay on their display across rotations
// and hinge transitions. The process that made the display owns it: macOS
// takes it away when that process ends, however it ends.
static id<VirtualScreen> screen;
CGDirectDisplayID configureDisplay(unsigned width, unsigned height, unsigned scale, unsigned hz, unsigned product) {
    @try {
        if (!screen) {
            NSObject *desc = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
            if (!desc) return 0;
            [desc setValue:@"Laminar" forKey:@"name"];
            [desc setValue:@(0x4c41) forKey:@"vendorID"];
            [desc setValue:@(product) forKey:@"productID"];
            // The same monitor every time: macOS keeps settings for each one it has met.
            [desc setValue:@1 forKey:@"serialNum"];
            [desc setValue:@3840 forKey:@"maxPixelsWide"];
            [desc setValue:@3840 forKey:@"maxPixelsHigh"];
            // About 110 points per inch, whatever the shape.
            double mm = 25.4 / (110 * scale);
            [desc setValue:[NSValue valueWithSize:NSMakeSize(width * mm, height * mm)] forKey:@"sizeInMillimeters"];
            [desc setValue:dispatch_get_main_queue() forKey:@"queue"];
            screen = [(id<VirtualScreen>)[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:desc];
        }
        NSMutableArray *modes = [NSMutableArray new];
        // 60 Hz stays on offer in case macOS refuses more.
        for (NSNumber *rate in hz > 60 ? @[@(hz), @60] : @[@60]) {
            id mode = [(id<VirtualMode>)[NSClassFromString(@"CGVirtualDisplayMode") alloc]
                        initWithWidth:width / scale height:height / scale refreshRate:rate.doubleValue];
            if (mode) [modes addObject:mode];
        }
        NSObject *settings = [NSClassFromString(@"CGVirtualDisplaySettings") new];
        if (modes.count && settings) {
            [settings setValue:modes forKey:@"modes"];
            [settings setValue:@(scale == 2) forKey:@"hiDPI"];
            if ([screen applySettings:settings]) return screen.displayID;
        }
    } @catch (NSException *exception) {
        NSLog(@"Virtual display unavailable: %@",exception.reason);
    }
    screen = nil;
    return 0;
}
void releaseDisplay(void) { screen = nil; }
