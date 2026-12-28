// Block RAM in all sixteen pairs of read and write width, both clock edges on each side, enables, masks and contents.
module noise(input clk, output reg [63:0] r);
  parameter [63:0] SEED = 1;
  initial r = 0;
  // starts at zero like all flip-flops of the chip; the inverted feedback leaves that state
  always @(posedge clk) r <= {r[62:0], ~(r[63] ^ r[62] ^ r[60] ^ r[59])} ^ {r[40:0], 23'd0} ^ SEED;
endmodule

module top(input rclk, input wclk, input [2:0] ctl, output [15:0] o);
  wire [63:0] r, w;
  noise #(.SEED(64'h9e3779b97f4a7c15)) nr(rclk, r);
  noise #(.SEED(64'hbf58476d1ce4e5b9)) nw(wclk, w);
  wire [15:0] q [0:15];
  genvar i;
  generate for (i = 0; i < 16; i = i + 1) begin : g
    localparam RM = i / 4, WM = i % 4;
    // few rows, so that reads often hit what was written
    wire [10:0] ra = {r[10:8], r[2:0] ^ i[2:0], 2'b0, r[5:3]}, wa = {w[10:8], w[2:0], 2'b0, w[5:3]};
    wire re = r[20 + i % 7] | ctl[0], we = w[20 + i % 5] & ctl[1], ce = r[40] | ctl[2];
    if (i % 4 == 0)
      SB_RAM40_4K #(.READ_MODE(RM), .WRITE_MODE(WM), .INIT_0(256'h0123456789abcdeffedcba98765432100f1e2d3c4b5a69788796a5b4c3d2e1f0),
        .INIT_9({8{32'hdeadbeef}}), .INIT_F({4{64'h8000000000000001}})) m
        (.RDATA(q[i]), .RCLK(rclk), .RCLKE(ce), .RE(re), .RADDR(ra), .WCLK(wclk), .WCLKE(w[30]), .WE(we), .WADDR(wa), .MASK(w[31:16]), .WDATA(w[47:32]));
    else if (i % 4 == 1)
      SB_RAM40_4KNR #(.READ_MODE(RM), .WRITE_MODE(WM), .INIT_0({16{16'h55aa}}), .INIT_7({16{16'h1234}})) m
        (.RDATA(q[i]), .RCLKN(rclk), .RCLKE(ce), .RE(re), .RADDR(ra), .WCLK(wclk), .WCLKE(w[30]), .WE(we), .WADDR(wa), .MASK(w[31:16]), .WDATA(w[47:32]));
    else if (i % 4 == 2)
      SB_RAM40_4KNW #(.READ_MODE(RM), .WRITE_MODE(WM), .INIT_1({16{16'ha55a}})) m
        (.RDATA(q[i]), .RCLK(rclk), .RCLKE(ce), .RE(re), .RADDR(ra), .WCLKN(wclk), .WCLKE(w[30]), .WE(we), .WADDR(wa), .MASK(w[31:16]), .WDATA(w[47:32]));
    else
      SB_RAM40_4KNRNW #(.READ_MODE(RM), .WRITE_MODE(WM), .INIT_2({16{16'h0ff0}})) m
        (.RDATA(q[i]), .RCLKN(rclk), .RCLKE(ce), .RE(re), .RADDR(ra), .WCLKN(wclk), .WCLKE(w[30]), .WE(we), .WADDR(wa), .MASK(w[31:16]), .WDATA(w[47:32]));
  end endgenerate
  // each output is one bit of every RAM, so that a wrong bit cannot hide behind another of the same RAM
  genvar b;
  generate for (b = 0; b < 16; b = b + 1) begin : h
    wire [15:0] column;
    for (i = 0; i < 16; i = i + 1) assign column[i] = q[i][b] & r[(b + i) % 16 + 44];
    assign o[b] = ^column;
  end endgenerate
endmodule
