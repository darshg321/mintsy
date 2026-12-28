// A little of everything that shows at the pads: a counter, a PLL, bits that leave with both edges of a clock, a clock that
// is passed on, a pad with two directions.
module top(input clk, input key, output led, output fast, output passed, output turned, output lane, output other,
           inout bus, output seen, output locked, output slow);
    reg [23:0] count = 0;
    always @(posedge clk) count <= count + 1;
    assign led = count[11] ^ key;
    wire clk125, clk25, lock;
    (* FREQUENCY_PIN_CLKI="50" *)
    EHXPLLL #(.CLKI_DIV(2), .CLKFB_DIV(5), .CLKOP_DIV(5), .CLKOP_CPHASE(4), .CLKOS_DIV(25), .CLKOS_CPHASE(24),
              .CLKOS_ENABLE("ENABLED"), .FEEDBK_PATH("CLKOP")) pll (
        .CLKI(clk), .CLKFB(clk125), .RST(1'b0), .STDBY(1'b0), .PHASESEL0(1'b0), .PHASESEL1(1'b0), .PHASEDIR(1'b0),
        .PHASESTEP(1'b0), .PHASELOADREG(1'b0), .PLLWAKESYNC(1'b0), .ENCLKOP(1'b0), .ENCLKOS(1'b0), .CLKOP(clk125), .CLKOS(clk25), .LOCK(lock));
    assign locked = lock;
    assign fast = clk25;
    // out of phase by half a period
    assign turned = ~clk25;
    ODDRX1F ddr(.D0(1'b0), .D1(1'b1), .SCLK(clk125), .RST(1'b0), .Q(passed));
    // a pattern that repeats every 7 bits
    reg [6:0] ring = 7'b0010111;
    always @(posedge clk125) ring <= {ring[4:0], ring[6:5]};
    ODDRX1F data(.D0(ring[6]), .D1(ring[5]), .SCLK(clk125), .RST(1'b0), .Q(lane));
    reg single = 0;
    always @(posedge clk125) single <= ring[6];
    assign other = single;
    assign bus = key ? count[4] : 1'bz;
    assign seen = bus;
    reg [3:0] slower = 0;
    always @(posedge clk25) slower <= slower + 1;
    assign slow = slower[3];
endmodule
